-- Values the store keeps about itself, one integer per key: `openalex_mapping` is the
-- version of the OpenAlex-to-graph mapping its OpenAlex values were last derived with.
CREATE TABLE meta (
    key TEXT PRIMARY KEY,
    value INTEGER NOT NULL
) STRICT;
