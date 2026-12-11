#!/usr/bin/env python3
"""Turn reader grades into figure/table truth and score the detector against it.

Grades are written by the reader's grading mode (`G` in the PDF view) to
``<data>/papers/<id>/objects-grades.json``. Two steps, both against a running
``lysilogy serve``:

  export  Freeze each complete paper's grades into ``objects-truth.json`` beside
          them, using the objects the server shows now for the same index.
  report  Score the server's current objects against every frozen truth file:
          per-paper misses and false detections, then F1 and median IoU.

Matching follows the knowledge-base branch's object metrics: a prediction
matches a truth object of the same kind, page and printed label whose caption
span it covers at least half of, and vice versa. Each truth region is scored
by IoU with its match's region; a miss scores 0. Caption overlap here counts
UTF-16 offsets rather than non-whitespace characters, which differs only at
the margins of a span. See docs/graded-objects.md.

Run: python3 scripts/grading/graded_objects.py report --data .lysilogy
"""
import argparse
import json
import re
import statistics
import sys
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

GRADES_FILE = "objects-grades.json"
TRUTH_FILE = "objects-truth.json"
KINDS = ("figure", "table")
DEFAULT_SERVER = "http://127.0.0.1:7321"


def label(value, kind):
    """Printed label without its kind prefix: `Fig. 2a` -> `2a`; None when unusable."""
    if not isinstance(value, str):
        return None
    prefix = r"(?:fig(?:ure)?\.?)" if kind == "figure" else r"table"
    value = re.sub(r"^" + prefix + r"\s*", "", value.strip(), flags=re.I).strip(" .:()").lower()
    return value if re.fullmatch(r"(?:[a-z]?[0-9]+(?:\.[0-9]+)*[a-z]?|[ivxlcdm]+)", value, flags=re.ASCII) else None


def rect_tuple(rect):
    if not isinstance(rect, dict):
        return None
    values = tuple(rect.get(key) for key in ("x_min", "y_min", "x_max", "y_max"))
    if not all(isinstance(value, (int, float)) for value in values):
        return None
    return values if values[0] < values[2] and values[1] < values[3] else None


def iou(truth, predicted):
    if truth is None or predicted is None:
        return 0.0
    left, top = max(truth[0], predicted[0]), max(truth[1], predicted[1])
    right, bottom = min(truth[2], predicted[2]), min(truth[3], predicted[3])
    overlap = max(0.0, right - left) * max(0.0, bottom - top)
    area = lambda r: (r[2] - r[0]) * (r[3] - r[1])  # noqa: E731
    return overlap / (area(truth) + area(predicted) - overlap)


def derive_truth(grades, artifact):
    """Truth objects from one complete grades file, or (None, reasons)."""
    objects = {o["id"]: o for o in artifact.get("objects", []) if o.get("kind") in KINDS}
    verdicts = grades.get("verdicts", {})
    reasons = [f"{oid}: no verdict" for oid in objects if oid not in verdicts]
    truth = []
    for oid, record in verdicts.items():
        detected = objects.get(oid)
        if detected is None or record.get("verdict") == "reject":
            continue
        region = detected.get("region") if record.get("verdict") == "correct" else record.get("region")
        if region is None:
            reasons.append(f"{oid}: correct verdict without a detector region")
            continue
        truth.append({"id": f"graded:{oid}", "kind": detected["kind"], "printed_label": detected["label"],
                      "page": detected["page"], "span": {"start": detected["anchor"]["start"], "end": detected["anchor"]["end"]},
                      "region": region})
    for addition in grades.get("additions", []):
        if addition.get("caption") is None:
            reasons.append(f"{addition['id']}: addition without a caption")
            continue
        truth.append({"id": f"graded:{addition['id']}", "kind": addition["kind"], "printed_label": addition["printed_label"],
                      "page": addition["page"], "span": addition["caption"], "region": addition["region"]})
    return (None, reasons) if reasons else (truth, [])


def covers(a, b):
    """Each span covers at least half of the other."""
    overlap = max(0, min(a["end"], b["end"]) - max(a["start"], b["start"]))
    return 2 * overlap >= a["end"] - a["start"] and 2 * overlap >= b["end"] - b["start"], overlap


def evaluate(truth, artifact):
    """Match current predictions to frozen truth for one paper."""
    predictions = [o for o in artifact.get("objects", []) if o.get("kind") in KINDS]
    choices = {}
    for n, prediction in enumerate(predictions):
        edges = []
        for j, item in enumerate(truth):
            if prediction["kind"] != item["kind"] or prediction["page"] != item["page"]:
                continue
            if label(prediction.get("label"), item["kind"]) != label(item["printed_label"], item["kind"]):
                continue
            ok, overlap = covers(prediction["anchor"], item["span"])
            if ok:
                size = (prediction["anchor"]["end"] - prediction["anchor"]["start"]) + (item["span"]["end"] - item["span"]["start"])
                edges.append((j, 2 * overlap / size if size else 0.0))
        if len(edges) == 1:
            choices[n] = edges[0]
    winners = {}
    for n, (j, score) in choices.items():
        if j not in winners or score > winners[j][1]:
            winners[j] = (n, score)
    matched = {n for n, _ in winners.values()}
    values, missed = [], []
    for j, item in enumerate(truth):
        n = winners.get(j, (None, None))[0]
        predicted = rect_tuple(predictions[n].get("region")) if n is not None else None
        values.append(iou(rect_tuple(item["region"]), predicted))
        if n is None:
            missed.append(item)
    return {"tp": len(winners), "fp": len(predictions) - len(winners), "fn": len(truth) - len(winners),
            "ious": values, "missed": missed,
            "unmatched": [predictions[n] for n in range(len(predictions)) if n not in matched]}


def summarize(results):
    tp, fp, fn = (sum(r[key] for r in results) for key in ("tp", "fp", "fn"))
    precision = tp / (tp + fp) if tp + fp else 0.0
    recall = tp / (tp + fn) if tp + fn else 0.0
    f1 = 2 * precision * recall / (precision + recall) if precision + recall else 0.0
    ious = [value for r in results for value in r["ious"]]
    return {"papers": len(results), "tp": tp, "fp": fp, "fn": fn, "f1": f1,
            "median_iou": statistics.median(ious) if ious else None}


def fetch_objects(server, paper_id):
    url = f"{server.rstrip('/')}/api/papers/{urllib.parse.quote(paper_id, safe='')}/objects?priority=background"
    with urllib.request.urlopen(url, timeout=120) as response:  # noqa: S310 - local server URL
        return json.load(response)["artifact"]


def graded_papers(data, name):
    for path in sorted((Path(data).expanduser() / "papers").glob(f"*/{name}")):
        yield path.parent.name, path


def export(data, server, out=sys.stdout):
    written = 0
    for paper_id, path in graded_papers(data, GRADES_FILE):
        grades = json.loads(path.read_text())
        if not grades.get("complete"):
            continue
        artifact = fetch_objects(server, paper_id)
        if artifact["reading_index_generation"] != f"\"{grades['index_sha256']}\"":
            print(f"{paper_id}: skipped, the reading index changed since grading", file=out)
            continue
        truth, reasons = derive_truth(grades, artifact)
        if truth is None:
            print(f"{paper_id}: skipped, " + "; ".join(reasons), file=out)
            continue
        document = {"schema_version": 1, "paper_id": paper_id, "index_sha256": grades["index_sha256"],
                    "grades_revision": grades.get("revision"), "grader": grades.get("grader", ""),
                    "graded_at": grades.get("updated_at"), "objects_generation": artifact.get("figure_detector_generation", ""),
                    "objects": truth}
        (path.parent / TRUTH_FILE).write_text(json.dumps(document, indent=2) + "\n")
        written += 1
    print(f"exported {written} paper(s)", file=out)
    return written


def report(data, server, out=sys.stdout):
    results = []
    for paper_id, path in graded_papers(data, TRUTH_FILE):
        truth = json.loads(path.read_text())
        artifact = fetch_objects(server, paper_id)
        if artifact["reading_index_generation"] != f"\"{truth['index_sha256']}\"":
            print(f"{paper_id}: skipped, the reading index changed since export", file=out)
            continue
        result = evaluate(truth["objects"], artifact)
        results.append(result)
        for item in result["missed"]:
            print(f"{paper_id} p.{item['page']} missed {item['kind']} {item['printed_label']}", file=out)
        for item in result["unmatched"]:
            print(f"{paper_id} p.{item['page']} false {item['kind']} {item['label']}", file=out)
    summary = summarize(results)
    median = "n/a" if summary["median_iou"] is None else f"{summary['median_iou']:.3f}"
    print(f"{summary['papers']} paper(s): tp {summary['tp']} fp {summary['fp']} fn {summary['fn']} "
          f"F1 {summary['f1']:.3f} median IoU {median}", file=out)
    return summary


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("command", choices=("export", "report"))
    parser.add_argument("--data", required=True, help="Lysilogy data directory (the server's --data)")
    parser.add_argument("--server", default=DEFAULT_SERVER, help=f"running lysilogy serve (default {DEFAULT_SERVER})")
    args = parser.parse_args(argv)
    try:
        (export if args.command == "export" else report)(args.data, args.server)
    except urllib.error.URLError as error:
        parser.exit(1, f"could not reach {args.server}: {error.reason}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
