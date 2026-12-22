//! A run of migrations (everything one start applied, across modules) is
//! recorded and can be reversed as a whole.

use laterite_core::migration::{self, begin_run, history, rollback_run};
use laterite_core::strata::*;
use laterite_core::{Migration, MigrationSet};
use sea_query::Alias;

/// Makes one table, and drops it again.
struct Make(&'static str, &'static str);

#[async_trait(?Send)]
impl Migration for Make {
    fn name(&self) -> &str {
        self.0
    }

    async fn up(&self, s: &mut Schema<'_>) -> CoreResult<()> {
        s.exec(
            Table::create()
                .table(Alias::new(self.1))
                .col(ColumnDef::new(Alias::new("id")).big_integer().not_null())
                .to_owned(),
        )
        .await
    }

    async fn down(&self, s: &mut Schema<'_>) -> CoreResult<()> {
        s.exec(Table::drop().table(Alias::new(self.1)).to_owned())
            .await
    }
}

fn blog(upto: usize) -> MigrationSet {
    let all: Vec<Box<dyn Migration>> = vec![
        Box::new(Make("0001_create_posts", "acme_posts")),
        Box::new(Make("0002_create_tags", "acme_tags")),
    ];
    MigrationSet::new("acme.blog", all.into_iter().take(upto).collect())
}

fn shop(upto: usize) -> MigrationSet {
    let all: Vec<Box<dyn Migration>> = vec![
        Box::new(Make("0001_create_orders", "acme_orders")),
        Box::new(Make("0002_create_refunds", "acme_refunds")),
    ];
    MigrationSet::new("acme.shop", all.into_iter().take(upto).collect())
}

fn ours(applied: &[migration::Applied]) -> Vec<(String, String)> {
    applied
        .iter()
        .filter(|a| a.module.starts_with("acme."))
        .map(|a| (a.module.clone(), a.name.clone()))
        .collect()
}

fn pair(module: &str, name: &str) -> (String, String) {
    (module.to_string(), name.to_string())
}

#[tokio::test]
async fn the_last_run_is_reversed_across_the_modules_it_touched() {
    let (db, _guard) = laterite_core::testing::connect_test(&[]).await;
    let (pool, backend) = (&db.pool, db.backend);

    // The first start applies one migration of each module.
    let first = begin_run();
    migration::run(pool, backend, &[blog(1), shop(1)])
        .await
        .unwrap();
    // A later start applies the second of each.
    let second = begin_run();
    assert!(second > first);
    migration::run(pool, backend, &[blog(2), shop(2)])
        .await
        .unwrap();

    let applied = history(pool, backend).await.unwrap();
    assert_eq!(
        ours(&applied),
        [
            pair("acme.blog", "0001_create_posts"),
            pair("acme.shop", "0001_create_orders"),
            pair("acme.blog", "0002_create_tags"),
            pair("acme.shop", "0002_create_refunds"),
        ]
    );
    let runs: Vec<Option<&str>> = applied
        .iter()
        .filter(|a| a.module.starts_with("acme."))
        .map(|a| a.run.as_deref())
        .collect();
    assert_eq!(
        runs,
        [Some(first.as_str()); 2]
            .into_iter()
            .chain([Some(second.as_str()); 2])
            .collect::<Vec<_>>()
    );

    // Undoing the last run takes back the second of each, the last applied first.
    let sets = [blog(2), shop(2)];
    let reversed = rollback_run(pool, backend, &sets).await.unwrap();
    assert_eq!(
        reversed,
        [
            pair("acme.shop", "0002_create_refunds"),
            pair("acme.blog", "0002_create_tags"),
        ]
    );
    assert_eq!(
        ours(&history(pool, backend).await.unwrap()),
        [
            pair("acme.blog", "0001_create_posts"),
            pair("acme.shop", "0001_create_orders"),
        ]
    );
    // What was reversed applies again, as a run of its own.
    begin_run();
    migration::run(pool, backend, &sets).await.unwrap();
    assert_eq!(ours(&history(pool, backend).await.unwrap()).len(), 4);

    // A migration of the run that is not compiled in stops the rollback.
    let said = rollback_run(pool, backend, &[blog(2)])
        .await
        .unwrap_err()
        .to_string();
    assert!(
        said.contains("0002_create_refunds of acme.shop is not compiled"),
        "{said}"
    );
}
