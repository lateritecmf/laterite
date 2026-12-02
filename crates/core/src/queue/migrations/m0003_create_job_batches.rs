//! Create the `job_batches` table.

use crate::queue::batch::JobBatches;
use crate::strata::*;

/// Creates `job_batches`, one row per batch with its counts.
pub struct Migration;

#[async_trait(?Send)]
impl crate::Migration for Migration {
    fn name(&self) -> &str {
        "0003_create_job_batches"
    }
    async fn up(&self, s: &mut Schema<'_>) -> CoreResult<()> {
        s.exec(
            Table::create()
                .table(JobBatches::Table)
                .if_not_exists()
                .col(
                    ColumnDef::new(JobBatches::Id)
                        .big_integer()
                        .not_null()
                        .auto_increment()
                        .primary_key(),
                )
                .col(ColumnDef::new(JobBatches::Name).text().not_null())
                .col(ColumnDef::new(JobBatches::Total).big_integer().not_null())
                .col(ColumnDef::new(JobBatches::Pending).big_integer().not_null())
                .col(ColumnDef::new(JobBatches::Failed).big_integer().not_null())
                .col(ColumnDef::new(JobBatches::Options).text().not_null())
                .col(ColumnDef::new(JobBatches::CancelledAt).text())
                .col(ColumnDef::new(JobBatches::CreatedAt).text().not_null())
                .col(ColumnDef::new(JobBatches::FinishedAt).text())
                .to_owned(),
        )
        .await
    }
    async fn down(&self, s: &mut Schema<'_>) -> CoreResult<()> {
        s.exec(Table::drop().table(JobBatches::Table).to_owned())
            .await
    }
}
