CREATE TABLE document_build_reason (
    publication_version_id TEXT NOT NULL,
    doc_mpath TEXT NOT NULL,
    reason TEXT NOT NULL,
    CONSTRAINT fk_publication_version
        FOREIGN KEY (publication_version_id)
        REFERENCES publication_version(id)
        ON DELETE CASCADE,
    CONSTRAINT fk_doc_el
        FOREIGN KEY (doc_mpath)
        REFERENCES document_element(doc_mpath)
        ON DELETE CASCADE,
    PRIMARY KEY (publication_version_id, doc_mpath, reason)
);

CREATE INDEX document_build_reason_doc_mpath_idx ON document_build_reason(doc_mpath);
CREATE INDEX document_build_reason_publication_version_idx ON document_build_reason(publication_version_id);

PRAGMA optimize;
