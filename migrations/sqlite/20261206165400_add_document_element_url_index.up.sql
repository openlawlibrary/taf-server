-- The `.rss` feed matches each element at a url and below it. It uses a range
-- over `document_element.url`. Without this index, a feed request reads the
-- full table.
CREATE INDEX IF NOT EXISTS document_element_url_idx ON document_element(url);

PRAGMA optimize;
