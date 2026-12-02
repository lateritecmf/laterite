//! The queue schema, as a portable one-file migration.
//!
//! Each migration is one file, listed below in apply order. Append new entries
//! at the end; never reorder or rename a shipped one.

crate::migration_set! {
    module_id: "laterite.queue",
    m0001_create_jobs,
    m0002_add_jobs_unique_key_index,
    m0003_create_job_batches,
}
