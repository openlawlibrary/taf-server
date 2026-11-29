-- Add down migration script here
PRAGMA foreign_keys = OFF;

DROP INDEX IF EXISTS element_title_url_idx;
DROP TABLE IF EXISTS element_title;

PRAGMA foreign_keys = ON;
