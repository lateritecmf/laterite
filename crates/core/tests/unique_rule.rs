//! The `unique` rule on a column that holds a number: the value a form sends
//! is text, and the probe has to compare the two on every backend.

use std::collections::HashMap;

use laterite_core::strata::*;
use laterite_core::validation::{validate, FieldRules, Mode, Rule};
use laterite_core::MigrationSet;
use sea_query::Alias;

struct Lockers;

#[async_trait(?Send)]
impl laterite_core::Migration for Lockers {
    fn name(&self) -> &str {
        "0001_create_lockers"
    }
    async fn up(&self, s: &mut Schema<'_>) -> CoreResult<()> {
        s.exec(
            Table::create()
                .table(Alias::new("lockers"))
                .col(
                    ColumnDef::new(Alias::new("id"))
                        .big_integer()
                        .not_null()
                        .auto_increment()
                        .primary_key(),
                )
                .col(
                    ColumnDef::new(Alias::new("member_id"))
                        .big_integer()
                        .not_null(),
                )
                .to_owned(),
        )
        .await
    }
}

async fn add(db: &Db, member: i64) -> i64 {
    let stmt = Query::insert()
        .into_table(Alias::new("lockers"))
        .columns([Alias::new("member_id")])
        .values_panic([member.into()])
        .to_owned();
    insert_returning_id(db, stmt, Alias::new("id"))
        .await
        .unwrap()
}

#[tokio::test]
async fn a_number_column_is_checked_against_the_text_a_form_sends() {
    let set = MigrationSet::new("acme", vec![Box::new(Lockers)]);
    let (db, _guard) = laterite_core::testing::connect_test(&[set]).await;
    let first = add(&db, 7).await;
    add(&db, 9).await;

    let fields = [FieldRules::new("member_id", "Member", vec![Rule::Unique])];
    let sent = |member: &str| HashMap::from([("member_id".to_string(), member.to_string())]);
    let taken = |bag: laterite_core::ErrorBag| !bag.messages("member_id").is_empty();

    let create = validate(
        &db,
        "lockers",
        "id",
        &fields,
        &sent("7"),
        Mode::Create,
        None,
    )
    .await
    .unwrap();
    assert!(taken(create));
    let free = validate(
        &db,
        "lockers",
        "id",
        &fields,
        &sent("8"),
        Mode::Create,
        None,
    )
    .await
    .unwrap();
    assert!(!taken(free));

    // The row being edited keeps its own value, and may not take another's.
    let own = first.to_string();
    let same = validate(
        &db,
        "lockers",
        "id",
        &fields,
        &sent("7"),
        Mode::Update,
        Some(&own),
    )
    .await
    .unwrap();
    assert!(!taken(same));
    let other = validate(
        &db,
        "lockers",
        "id",
        &fields,
        &sent("9"),
        Mode::Update,
        Some(&own),
    )
    .await
    .unwrap();
    assert!(taken(other));
}
