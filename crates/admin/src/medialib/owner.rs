//! Who a file outside the library belongs to, and what happens when they let
//! go. Such a file has one owner at a time: the person who uploaded it, until
//! the form is saved, and from then the record whose field holds it. When
//! the owner lets go (the file is taken off the field, the record is
//! deleted, the upload is removed or its page left, the person signs out)
//! the file goes at once: its record, its variants and its bytes. Nothing
//! waits for a sweep.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, SecondsFormat, Utc};
use laterite_core::query::{bind_values, build, AnyRowExt};
use laterite_core::record::{ModelListener, Op, Record, SaveCx, SavedCx};
use laterite_core::strata::async_trait;
use laterite_core::validation::ErrorBag;
use laterite_core::{Db, Registry, Text};
use laterite_media::link::MediaLinks;
use laterite_media::record::Media;
use laterite_media::{blob_path, link, record, variant, DiskReg, LocalDisk, StorageDriver};
use sea_query::{Expr, Query};

use super::{DISK, PRIVATE_DISK};

/// Every disk by name: the registered ones, and the two the admin keeps
/// under the storage directory when none is registered under their names.
pub(crate) type Drivers = HashMap<String, Arc<dyn StorageDriver>>;

/// The disks a file may sit on, by name.
pub(crate) fn drivers(registry: &Registry, storage_dir: &str) -> Drivers {
    let mut by_name: Drivers = registry
        .contributions::<DiskReg>()
        .into_iter()
        .map(|d| (d.item.name.clone(), Arc::clone(&d.item.driver)))
        .collect();
    for (name, folder) in [(DISK, "media"), (PRIVATE_DISK, PRIVATE_DISK)] {
        by_name
            .entry(name.to_string())
            .or_insert_with(|| Arc::new(LocalDisk::new(format!("{storage_dir}/{folder}"))));
    }
    by_name
}

/// What marks an upload that no record holds yet, in the record's `meta`.
pub(crate) const HOLD: &str = "hold";

/// Removes each of `ids` that is outside the library and that no record
/// holds: its variants, its record, and its bytes when no other record
/// shares them. Returns how many went. A library file, or one a record still
/// holds, is left alone.
pub(crate) async fn release(db: &Db, drivers: &Drivers, ids: &[i64]) -> usize {
    let mut gone = 0;
    for id in ids {
        let Ok(Some(file)) = record::find(db, *id).await else {
            continue;
        };
        if file.in_library || !link::users_of(db, *id).await.is_ok_and(|u| u.is_empty()) {
            continue;
        }
        let variants = variant::list_for(db, *id).await.unwrap_or_default();
        let _ = variant::delete_for(db, *id).await;
        let last = match record::delete(db, *id).await {
            Ok(last) => last,
            Err(e) => {
                tracing::warn!(error = %e, media = id, "a released file's record could not be removed");
                continue;
            }
        };
        gone += 1;
        if let (true, Some(driver)) = (last, drivers.get(&file.disk)) {
            for v in &variants {
                let _ = driver.delete(&v.path).await;
            }
            if let Err(e) = driver.delete(&blob_path(&file.hash)).await {
                tracing::warn!(error = %e, hash = %file.hash, "a released file's bytes could not be removed");
            }
        }
    }
    gone
}

/// The uploads `user_id` made that no record holds yet; with `before`, only
/// those made earlier than it.
pub(crate) async fn held_by(
    db: &Db,
    user_id: i64,
    before: Option<DateTime<Utc>>,
) -> Result<Vec<i64>, sqlx::Error> {
    // The statement is not `Send`: it is built and rendered before any await.
    let (sql, values) = {
        let mut find = Query::select()
            .column(Media::Id)
            .from(Media::Table)
            .and_where(Expr::col(Media::InLibrary).eq(0))
            .and_where(Expr::col(Media::CreatedBy).eq(user_id))
            .and_where(Expr::col(Media::Meta).like(format!("%\"{HOLD}\":true%")))
            .and_where(
                Expr::col(Media::Id).not_in_subquery(
                    Query::select()
                        .column(MediaLinks::MediaId)
                        .from(MediaLinks::Table)
                        .to_owned(),
                ),
            )
            .to_owned();
        if let Some(before) = before {
            find.and_where(
                Expr::col(Media::CreatedAt).lt(before.to_rfc3339_opts(SecondsFormat::Micros, true)),
            );
        }
        build(db.backend, find)
    };
    let rows = bind_values(sqlx::query(&sql), values)
        .fetch_all(&db.pool)
        .await?;
    rows.iter().map(|r| r.get_int("id")).collect()
}

/// Removes the uploads `user_id` made that no record came to hold. Returns
/// how many went.
pub(crate) async fn drop_holds(
    db: &Db,
    drivers: &Drivers,
    user_id: i64,
    before: Option<DateTime<Utc>>,
) -> usize {
    match held_by(db, user_id, before).await {
        Ok(ids) => release(db, drivers, &ids).await,
        Err(e) => {
            tracing::warn!(error = %e, user = user_id, "reading a person's unsaved uploads failed");
            0
        }
    }
}

/// The files `entity`'s record `id` holds, read on the write's own
/// connection.
async fn held(cx: &mut SaveCx<'_>, entity: &str, id: &str) -> Vec<i64> {
    let (sql, values) = build(
        cx.backend(),
        Query::select()
            .column(MediaLinks::MediaId)
            .from(MediaLinks::Table)
            .and_where(Expr::col(MediaLinks::OwnerType).eq(entity))
            .and_where(Expr::col(MediaLinks::OwnerId).eq(id))
            .to_owned(),
    );
    match bind_values(sqlx::query(&sql), values)
        .fetch_all(&mut *cx.conn())
        .await
    {
        Ok(rows) => rows
            .iter()
            .filter_map(|r| r.get_int("media_id").ok())
            .collect(),
        Err(e) => {
            tracing::warn!(error = %e, entity, id, "reading a record's files failed");
            Vec::new()
        }
    }
}

/// Whether `entity`'s row `id` is gone from its table, asked on the write's
/// own connection. `false` when the row is there or the table cannot be read.
async fn row_gone(cx: &mut SaveCx<'_>, entity: &str, id: &str) -> bool {
    let Ok(number) = id.parse::<i64>() else {
        return false;
    };
    let (sql, values) = build(
        cx.backend(),
        Query::select()
            .expr(Expr::val(1))
            .from(sea_query::Alias::new(entity))
            .and_where(Expr::col(sea_query::Alias::new("id")).eq(number))
            .to_owned(),
    );
    matches!(
        bind_values(sqlx::query(&sql), values)
            .fetch_optional(&mut *cx.conn())
            .await,
        Ok(None)
    )
}

/// Lets go of a record's files as the record does: one taken off a field in
/// a save goes once the save commits, and a deleted record's go with it.
pub(crate) struct Owned {
    drivers: Drivers,
    /// What each record held as its write began, by entity and id.
    before: Mutex<HashMap<(String, String), Vec<i64>>>,
}

impl Owned {
    /// The listener, over the disks files sit on.
    pub(crate) fn new(drivers: Drivers) -> Self {
        Self {
            drivers,
            before: Mutex::default(),
        }
    }

    fn keep(&self, entity: &str, id: &str, ids: Vec<i64>) {
        if let Ok(mut before) = self.before.lock() {
            match ids.is_empty() {
                true => before.remove(&(entity.to_string(), id.to_string())),
                false => before.insert((entity.to_string(), id.to_string()), ids),
            };
        }
    }

    fn take(&self, entity: &str, id: &str) -> Vec<i64> {
        self.before
            .lock()
            .ok()
            .and_then(|mut before| before.remove(&(entity.to_string(), id.to_string())))
            .unwrap_or_default()
    }
}

#[async_trait]
impl ModelListener for Owned {
    async fn before_save(
        &self,
        cx: &mut SaveCx<'_>,
        rec: &mut Record,
        _op: Op,
    ) -> Result<(), ErrorBag> {
        if let Some(id) = rec.id() {
            let id = id.to_string();
            let ids = held(cx, rec.entity(), &id).await;
            self.keep(rec.entity(), &id, ids);
        }
        Ok(())
    }

    async fn after_save(&self, cx: &SavedCx<'_>, rec: &Record, _op: Op) {
        let Some(id) = rec.id() else {
            return;
        };
        let before = self.take(rec.entity(), &id.to_string());
        if !before.is_empty() {
            // Whatever the record still holds is skipped by `release`.
            release(cx.db(), &self.drivers, &before).await;
        }
    }

    async fn deleted(&self, cx: &mut SaveCx<'_>, rec: &Record) -> Result<(), Text> {
        let Some(id) = rec.id() else {
            return Ok(());
        };
        let id = id.to_string();
        // A record moved to the trash is still there, and keeps its files:
        // they go when the row itself does. When that cannot be told, they stay.
        if !row_gone(cx, rec.entity(), &id).await {
            return Ok(());
        }
        let ids = held(cx, rec.entity(), &id).await;
        if ids.is_empty() {
            return Ok(());
        }
        let (sql, values) = build(
            cx.backend(),
            Query::delete()
                .from_table(MediaLinks::Table)
                .and_where(Expr::col(MediaLinks::OwnerType).eq(rec.entity()))
                .and_where(Expr::col(MediaLinks::OwnerId).eq(id.as_str()))
                .to_owned(),
        );
        if let Err(e) = bind_values(sqlx::query(&sql), values)
            .execute(&mut *cx.conn())
            .await
        {
            tracing::warn!(error = %e, entity = rec.entity(), id, "a deleted record's file links could not be removed");
            return Ok(());
        }
        self.keep(rec.entity(), &id, ids);
        Ok(())
    }

    async fn after_delete(&self, cx: &SavedCx<'_>, rec: &Record) {
        let Some(id) = rec.id() else {
            return;
        };
        let ids = self.take(rec.entity(), &id.to_string());
        release(cx.db(), &self.drivers, &ids).await;
    }
}
