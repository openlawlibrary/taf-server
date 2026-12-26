//! The history module contains tools for interacting with the history of the Fonds.
// The changes module contains logic for inserting change objects into the database.
pub mod changes;
// The rdf module contains helper functions that work with loading, parsing and querying the RDF graph using `sophia`.
pub mod rdf;
// The toc module reads the table of contents of every HTML version into the database.
pub mod toc;
