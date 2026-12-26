ALTER TABLE publication DROP COLUMN toc_fingerprint;
DROP TABLE IF EXISTS element_position;
DROP TABLE IF EXISTS element_title;
DROP TABLE IF EXISTS element_url;

CREATE TABLE element_title (
    publication_version_id TEXT NOT NULL,
    url TEXT NOT NULL,
    title TEXT,
    CONSTRAINT fk_publication_version
        FOREIGN KEY (publication_version_id)
        REFERENCES publication_version(id)
        ON DELETE CASCADE,
    PRIMARY KEY (publication_version_id, url)
);
CREATE INDEX element_title_url_idx ON element_title(url);
