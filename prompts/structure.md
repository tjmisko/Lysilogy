Task: the paper's printed outline and its logical units.

outline: every heading the paper prints, in reading order. Include numbered sections and subsections, unnumbered headings such as Abstract, Acknowledgments and References, and appendix headings. Leave out the paper's title, running heads, figure and table captions, theorem and definition labels, and list items. For each heading:
- number: the number or letter as printed (such as "3.1" or "A"), or null if it has none.
- title: the heading's words without the number.
- level: 1 for a top-level section, 2 for a subsection, and so on.
- page: the page the heading is printed on.
- printed_line: the heading's line exactly as printed, number included.

units: divide the paper into logical units, each a stretch that does one job for the reader, such as stating the problem, reviewing prior work, setting out a model, reporting the main experiment, or discussing limits. A unit is a run of consecutive outline entries; together the units cover every entry once, in order. A typical paper has 4 to 10 units; a long one may have more. For each unit:
- title: a short name for what the unit does (not a copy of a heading).
- synthesis: exactly two sentences on what the unit establishes.
- question: the question the unit answers, phrased as a question.
- first_entry and last_entry: the 0-based positions in outline of the unit's first and last heading.
- page_start and page_end: the pages the unit spans.

If the paper has no usable outline (fewer than three headings, or headings that do not divide its body), return an empty outline and give each unit page_start and page_end, with first_entry and last_entry null.
