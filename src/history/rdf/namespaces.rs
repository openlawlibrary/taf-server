#![allow(
    clippy::inline_modules,
    reason = "We expect to enumerate namespaces in this module"
)]

/// This module contains the RDF namespaces used by Fonds.
use sophia::api::namespace;

/// Open Law Library ontology.
pub mod oll {
    use super::namespace;
    namespace! {
        "https://open.law/us/ngo/oll/_ontology/v0.1/ontology.owl#",
        CollectionVersion,
        DocumentVersion,
        docId,
        codifiedDate,
        buildReason,
        lastValidPublication,
        lastValidCodifiedDate,
        hasChanges,
        documentMaterializedPath,
        url,
        reason,
        status,
        libraryMaterializedPath,
        archivedHtml
    }
}

/// Dublin Core Terms ontology.
pub mod dcterms {
    use super::namespace;

    namespace! {
        "http://purl.org/dc/terms/",
        available,
        title
    }
}
