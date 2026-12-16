Task: find every figure and table on these pages.

Each page comes as an image, after a line that gives its page number and its size in pixels. The pages may be scans: tilted, grey or noisy.

figures: every figure and table that has a printed caption, in the order the pages show them. A figure with several panels under one caption is one entry. Leave out algorithms, code listings, equations, logos and anything without a caption. If the pages hold none, return an empty list. For each one:
- page: the page number from the line before the image.
- kind: figure or table, as its caption calls it.
- label: the label that starts the caption, as printed, such as "Figure 3", "Fig. 3" or "Table II".
- box: the rectangle that holds the whole figure or table without its caption, in pixels of that page's image. x1 and y1 are the top left corner, x2 and y2 the bottom right, measured from the image's top left corner. Each edge touches the outermost ink on its side: no margin, and nothing cut off. Include axis labels, tick labels, legends, panel titles and panel labels such as (a) and (b). For a table, include every row from the first rule or header to the last, and any notes printed under the table. Leave out the caption and the body text around it; an edge must never run through a line of text.
- caption_box: the rectangle that holds the whole caption, from the first letter of its label to the end of its last line, measured the same way. Each edge touches the caption's outermost ink.
- caption: the whole caption exactly as printed, from its label to its last word. Copy every sentence however long the caption is; do not shorten or summarise it.
