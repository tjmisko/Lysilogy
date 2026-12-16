Task: draw two boxes for {label} on this image.

The image is a sharp crop of page {page} of a paper, cut around {label} with some of the page around it. It may also show parts of other figures, the caption, and body text.

- box: the rectangle that holds the whole of {label} without its caption, in pixels of this image. x1 and y1 are the top left corner, x2 and y2 the bottom right, measured from the image's top left corner. Include axis labels, tick labels, legends, panel titles, panel labels such as (a) and (b), and for a table every row and any notes printed under it. Nothing of it may fall outside the box, and no edge may run through a line of text: put each edge in the white space just past the outermost ink.
- caption_box: the rectangle that holds the whole caption of {label}, from the first letter of its label to the end of its last line, drawn the same way.
