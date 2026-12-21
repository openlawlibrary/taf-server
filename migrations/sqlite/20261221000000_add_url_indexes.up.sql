CREATE INDEX IF NOT EXISTS document_element_url_idx ON document_element(url);
CREATE INDEX IF NOT EXISTS library_url_idx ON library(url);

PRAGMA optimize;
