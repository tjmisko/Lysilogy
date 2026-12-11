"""Unit tests for grade export and detector scoring.

Run from the repository root: python3 -B -m unittest scripts/grading/test_graded_objects.py
"""
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

import graded_objects as g  # noqa: E402

BOX = {"x_min": 10, "y_min": 10, "x_max": 110, "y_max": 110}


def prediction(oid, kind="figure", printed="Figure 1", page=1, span=(0, 20), region=BOX):
    return {"id": oid, "kind": kind, "label": printed, "page": page,
            "anchor": {"page": page, "start": span[0], "end": span[1]}, "region": region}


def artifact(*objects, generation="abc"):
    return {"reading_index_generation": f"\"{generation}\"", "figure_detector_generation": "det", "objects": list(objects)}


def grades(verdicts, additions=(), complete=True):
    return {"index_sha256": "abc", "complete": complete, "verdicts": verdicts, "additions": list(additions),
            "revision": "r1", "grader": "t", "updated_at": "2026-12-10T00:00:00Z"}


class Labels(unittest.TestCase):
    def test_should_strip_kind_prefixes_when_normalizing_printed_labels(self):
        self.assertEqual(g.label("Fig. 2a", "figure"), "2a")
        self.assertEqual(g.label("Table IV", "table"), "iv")
        self.assertEqual(g.label("S1", "figure"), "s1")
        self.assertIsNone(g.label("Figure", "figure"))
        self.assertIsNone(g.label(None, "table"))


class Truth(unittest.TestCase):
    def test_should_use_detector_regions_for_correct_and_drawn_regions_for_corrected_objects(self):
        drawn = {"x_min": 0, "y_min": 0, "x_max": 50, "y_max": 50}
        current = artifact(prediction("fig-1"), prediction("fig-2", printed="Figure 2", span=(30, 50)),
                           prediction("fig-3", printed="Figure 3", span=(60, 80)))
        truth, reasons = g.derive_truth(grades({"fig-1": {"verdict": "correct"}, "fig-2": {"verdict": "region", "region": drawn},
                                                "fig-3": {"verdict": "reject"}}), current)
        self.assertEqual(reasons, [])
        self.assertEqual([item["id"] for item in truth], ["graded:fig-1", "graded:fig-2"])
        self.assertEqual(truth[0]["region"], BOX)
        self.assertEqual(truth[1]["region"], drawn)

    def test_should_refuse_a_paper_when_an_object_lacks_a_verdict_or_an_addition_lacks_a_caption(self):
        current = artifact(prediction("fig-1"), prediction("fig-2", printed="Figure 2", region=None))
        addition = {"id": "add-1", "kind": "table", "printed_label": "2", "page": 2, "region": BOX, "caption": None}
        truth, reasons = g.derive_truth(grades({"fig-2": {"verdict": "correct"}}, [addition]), current)
        self.assertIsNone(truth)
        self.assertEqual(len(reasons), 3, reasons)


class Scoring(unittest.TestCase):
    def test_should_match_by_kind_page_label_and_caption_when_scoring(self):
        truth = [{"id": "graded:fig-1", "kind": "figure", "printed_label": "Figure 1", "page": 1,
                  "span": {"start": 0, "end": 20}, "region": BOX}]
        half = {"x_min": 10, "y_min": 10, "x_max": 60, "y_max": 110}
        result = g.evaluate(truth, artifact(prediction("fig-1", region=half), prediction("tab-1", kind="table", printed="Table 1")))
        self.assertEqual((result["tp"], result["fp"], result["fn"]), (1, 1, 0))
        self.assertAlmostEqual(result["ious"][0], 0.5)
        self.assertEqual([item["id"] for item in result["unmatched"]], ["tab-1"])

    def test_should_score_a_miss_as_zero_iou_when_no_prediction_covers_the_caption(self):
        truth = [{"id": "graded:fig-1", "kind": "figure", "printed_label": "1", "page": 1,
                  "span": {"start": 0, "end": 20}, "region": BOX}]
        result = g.evaluate(truth, artifact(prediction("fig-1", span=(15, 60))))
        self.assertEqual((result["tp"], result["fp"], result["fn"]), (0, 1, 1))
        self.assertEqual(result["ious"], [0.0])

    def test_should_report_f1_and_median_iou_when_summarizing_papers(self):
        summary = g.summarize([{"tp": 3, "fp": 1, "fn": 1, "ious": [1.0, 0.5, 0.0]},
                               {"tp": 1, "fp": 0, "fn": 0, "ious": [0.75]}])
        self.assertAlmostEqual(summary["f1"], 0.8)
        self.assertAlmostEqual(summary["median_iou"], 0.625)
        self.assertIsNone(g.summarize([])["median_iou"])


class Commands(unittest.TestCase):
    def setUp(self):
        self.data = tempfile.TemporaryDirectory()
        self.paper = Path(self.data.name) / "papers" / "p1"
        self.paper.mkdir(parents=True)

    def tearDown(self):
        self.data.cleanup()

    def test_should_export_then_report_when_the_index_is_unchanged(self):
        (self.paper / g.GRADES_FILE).write_text(json.dumps(grades({"fig-1": {"verdict": "correct"}})))
        current = artifact(prediction("fig-1"))
        with mock.patch.object(g, "fetch_objects", return_value=current):
            self.assertEqual(g.export(self.data.name, "http://unused", out=io.StringIO()), 1)
            summary = g.report(self.data.name, "http://unused", out=io.StringIO())
        self.assertEqual((summary["tp"], summary["fp"], summary["fn"]), (1, 0, 0))
        self.assertEqual(summary["median_iou"], 1.0)

    def test_should_skip_papers_when_incomplete_or_regraded_against_another_index(self):
        (self.paper / g.GRADES_FILE).write_text(json.dumps(grades({}, complete=False)))
        with mock.patch.object(g, "fetch_objects", return_value=artifact()):
            self.assertEqual(g.export(self.data.name, "http://unused", out=io.StringIO()), 0)
        (self.paper / g.GRADES_FILE).write_text(json.dumps(grades({"fig-1": {"verdict": "correct"}})))
        out = io.StringIO()
        with mock.patch.object(g, "fetch_objects", return_value=artifact(prediction("fig-1"), generation="other")):
            self.assertEqual(g.export(self.data.name, "http://unused", out=out), 0)
        self.assertIn("reading index changed", out.getvalue())
        self.assertFalse((self.paper / g.TRUTH_FILE).exists())


if __name__ == "__main__":
    unittest.main()
