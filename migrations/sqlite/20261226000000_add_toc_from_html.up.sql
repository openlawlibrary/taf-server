-- Table of contents read from the index.json files of every HTML version, per
-- publication. Replaces element_title, which was read from the RDF.
DROP TABLE IF EXISTS element_title;

-- Every url in any index.json of the fonds.
CREATE TABLE element_url (
    id INTEGER PRIMARY KEY,
    fonds TEXT NOT NULL,
    url TEXT NOT NULL,
    CONSTRAINT fk_fonds FOREIGN KEY (fonds) REFERENCES fonds(name) ON DELETE CASCADE,
    UNIQUE (fonds, url)
);

-- Title of a url from `version` on, within one publication: a row only when
-- the title changes.
CREATE TABLE element_title (
    url_id INTEGER NOT NULL,
    publication_id TEXT NOT NULL,
    version TEXT NOT NULL,
    title TEXT NOT NULL,
    CONSTRAINT fk_url FOREIGN KEY (url_id) REFERENCES element_url(id) ON DELETE CASCADE,
    CONSTRAINT fk_publication FOREIGN KEY (publication_id) REFERENCES publication(id) ON DELETE CASCADE,
    PRIMARY KEY (url_id, publication_id, version)
);
CREATE INDEX element_title_publication_idx ON element_title(publication_id);

-- Position of a url among the children of `parent_url_id` within one
-- publication, from `version` on. A url has a row from the version it is
-- first listed under the parent in, and a new one from each version that
-- changes its position. Its last row has `valid_until`, the first version it
-- is no longer listed under the parent in; NULL if it still is in the
-- publication's last version.
CREATE TABLE element_position (
    url_id INTEGER NOT NULL,
    parent_url_id INTEGER NOT NULL,
    publication_id TEXT NOT NULL,
    version TEXT NOT NULL,
    valid_until TEXT,
    position INTEGER NOT NULL,
    CONSTRAINT fk_url FOREIGN KEY (url_id) REFERENCES element_url(id) ON DELETE CASCADE,
    CONSTRAINT fk_parent FOREIGN KEY (parent_url_id) REFERENCES element_url(id) ON DELETE CASCADE,
    CONSTRAINT fk_publication FOREIGN KEY (publication_id) REFERENCES publication(id) ON DELETE CASCADE
);
CREATE INDEX element_position_parent_idx ON element_position(parent_url_id, publication_id, version);
CREATE INDEX element_position_url_idx ON element_position(url_id);
CREATE INDEX element_position_publication_idx ON element_position(publication_id);

-- Fingerprint of the HTML commits a publication's table of contents was read
-- from, NULL until it is read without errors. An update reads a publication
-- again only when its fingerprint differs.
ALTER TABLE publication ADD COLUMN toc_fingerprint TEXT;

PRAGMA optimize;
