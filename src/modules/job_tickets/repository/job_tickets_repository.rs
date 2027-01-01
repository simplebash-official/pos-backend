use crate::clients::db::Db;
use crate::clients::mongo::i64_from_facet_branch;
use crate::clients::sqlite::{SqlFilter, bson_to_iso, like_pattern, now_utc_iso, regexp_pattern};
use crate::clients::tenant_db::{ScopedCollection, TenantDatabase};
use crate::clients::uow::{Backend, Unit};
use crate::core::error::{AppError, AppResult};
use crate::domain::jobs::{IN_PROGRESS_JOB_STATUSES, JobSort, JobSortDirection, JobSortField};
use crate::modules::job_tickets::JobTicket;
use chrono::{DateTime, Utc};
use futures_util::TryStreamExt;
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{self, Bson, DateTime as BsonDateTime, Document, doc};
use mongodb::options::ReturnDocument;
use sqlx::Row;

fn tickets<T: JobTicket>(db: &TenantDatabase) -> ScopedCollection<T> {
    db.collection(T::TABLE)
}

/// What `count_jobs` found.
#[derive(Debug)]
pub(in crate::modules::job_tickets) struct JobCounts {
    /// Jobs created in `[today_start, today_end)`.
    pub today_job_count: u64,
    /// What those jobs charge.
    pub today_revenue_cents: i64,
    /// Every job, of any day, still being worked on.
    pub open_job_count: u64,
}

/// Counts today's jobs, adds up their prices and counts the ones still open, in one round trip.
pub(in crate::modules::job_tickets) async fn count_jobs<T: JobTicket>(
    db: &Db,
    today_start: DateTime<Utc>,
    today_end: DateTime<Utc>,
) -> AppResult<JobCounts> {
    match db {
        Db::Mongo(db) => {
            let pipeline = vec![doc! {
                "$facet": {
                    "today": [
                        {
                            "$match": {
                                "deleted_at": { "$exists": false },
                                "created_at": {
                                    "$gte": BsonDateTime::from_chrono(today_start),
                                    "$lt": BsonDateTime::from_chrono(today_end),
                                }
                            }
                        },
                        {
                            "$group": {
                                "_id": null,
                                "sum": { "$sum": "$price_cents" },
                                "count": { "$sum": 1 },
                            }
                        }
                    ],
                    "open": [
                        {
                            "$match": {
                                "deleted_at": { "$exists": false },
                                "status": { "$in": IN_PROGRESS_JOB_STATUSES.to_vec() },
                            }
                        },
                        { "$count": "count" }
                    ],
                }
            }];

            let mut cursor = tickets::<T>(db).aggregate(pipeline).await?;
            let Some(result) = cursor.try_next().await? else {
                return Ok(JobCounts {
                    today_job_count: 0,
                    today_revenue_cents: 0,
                    open_job_count: 0,
                });
            };

            let today_job_count = i64_from_facet_branch(&result, "today", "count")? as u64;
            let today_revenue_cents = i64_from_facet_branch(&result, "today", "sum")?;
            let open_job_count = i64_from_facet_branch(&result, "open", "count")? as u64;

            Ok(JobCounts {
                today_job_count,
                today_revenue_cents,
                open_job_count,
            })
        }
        Db::Sqlite(pool) => {
            let start_iso = today_start.to_rfc3339();
            let end_iso = today_end.to_rfc3339();

            let in_progress = ["?"; IN_PROGRESS_JOB_STATUSES.len()].join(", ");
            let sql = format!(
                r#"
                SELECT
                    COUNT(CASE WHEN created_at >= ? AND created_at < ? THEN 1 ELSE NULL END) as today_job_count,
                    COALESCE(SUM(CASE WHEN created_at >= ? AND created_at < ? THEN price_cents ELSE 0 END), 0) as today_revenue_cents,
                    COUNT(CASE WHEN status IN ({in_progress}) THEN 1 ELSE NULL END) as open_job_count
                FROM {table}
                WHERE deleted_at IS NULL
                "#,
                table = T::TABLE,
            );
            let mut query = sqlx::query(&sql)
                .bind(&start_iso)
                .bind(&end_iso)
                .bind(&start_iso)
                .bind(&end_iso);
            for status in IN_PROGRESS_JOB_STATUSES {
                query = query.bind(status);
            }
            let row = query.fetch_one(pool).await?;

            let today_job_count: i64 = row.get("today_job_count");
            let today_revenue_cents: i64 = row.get("today_revenue_cents");
            let open_job_count: i64 = row.get("open_job_count");

            Ok(JobCounts {
                today_job_count: today_job_count as u64,
                today_revenue_cents,
                open_job_count: open_job_count as u64,
            })
        }
    }
}

pub(in crate::modules::job_tickets) async fn find_by_id<T: JobTicket>(
    unit: impl Into<Unit<'_>>,
    id: ObjectId,
) -> AppResult<Option<T>> {
    let mut unit = unit.into();
    match unit.backend().await? {
        Backend::Mongo(db, session) => Ok(crate::in_session!(
            tickets::<T>(db).find_one(doc! { "_id": id, "deleted_at": { "$exists": false } }),
            session
        )?),
        Backend::Sqlite(mut conn) => {
            let row_opt = sqlx::query(&format!(
                "SELECT * FROM {} WHERE id = ? AND deleted_at IS NULL",
                T::TABLE
            ))
            .bind(id.to_hex())
            .fetch_optional(&mut *conn)
            .await?;

            row_opt.map(|row| T::from_row(&row)).transpose()
        }
    }
}

pub(in crate::modules::job_tickets) async fn find_by_id_or_key<T: JobTicket>(
    db: &Db,
    id_or_key: &str,
) -> AppResult<Option<T>> {
    if let Ok(object_id) = ObjectId::parse_str(id_or_key)
        && let Some(doc) = find_by_id(db, object_id).await?
    {
        return Ok(Some(doc));
    }
    find_by_key(db, id_or_key).await
}

pub(in crate::modules::job_tickets) async fn find_by_key<T: JobTicket>(
    db: &Db,
    key: &str,
) -> AppResult<Option<T>> {
    match db {
        Db::Mongo(db) => Ok(tickets::<T>(db)
            .find_one(doc! { "key": key, "deleted_at": { "$exists": false } })
            .await?),
        Db::Sqlite(pool) => {
            let row_opt = sqlx::query(&format!(
                "SELECT * FROM {} WHERE key = ? AND deleted_at IS NULL",
                T::TABLE
            ))
            .bind(key)
            .fetch_optional(pool)
            .await?;

            row_opt.map(|row| T::from_row(&row)).transpose()
        }
    }
}

/// A job deleted with a reason. One deleted before a reason was asked for is not found.
pub(in crate::modules::job_tickets) async fn find_deleted_by_id_or_key<T: JobTicket>(
    db: &Db,
    id_or_key: &str,
) -> AppResult<Option<T>> {
    match db {
        Db::Mongo(db) => {
            let mut names = vec![doc! { "key": id_or_key }];
            if let Ok(id) = ObjectId::parse_str(id_or_key) {
                names.push(doc! { "_id": id });
            }
            Ok(tickets::<T>(db)
                .find_one(doc! { "$or": names, "deletion": { "$exists": true } })
                .await?)
        }
        Db::Sqlite(pool) => sqlx::query(&format!(
            "SELECT * FROM {} WHERE (key = ? OR id = ?) AND deletion IS NOT NULL",
            T::TABLE
        ))
        .bind(id_or_key)
        .bind(id_or_key)
        .fetch_optional(pool)
        .await?
        .map(|row| T::from_row(&row))
        .transpose(),
    }
}

/// The field a MongoDB sort works out for itself, removed again before the job is read.
const SORT_VALUE: &str = "sort_value";

/// The MongoDB stages that put jobs in the order `sort` asks for. `jobs_service` merges the kinds
/// by the same rules, and [`sqlite_order`] is the other store's copy of them.
fn mongo_order(sort: Option<JobSort>) -> Vec<Document> {
    let newest_change = doc! { "updated_at": -1, "key": -1 };
    let Some(JobSort { field, direction }) = sort else {
        return vec![doc! { "$sort": newest_change }];
    };
    let direction = match direction {
        JobSortDirection::Asc => 1,
        JobSortDirection::Desc => -1,
    };
    let (worked_out, mut order) = match field {
        JobSortField::Ticket => (None, doc! { "ticket_number": direction }),
        JobSortField::Created => (None, doc! { "created_at": direction }),
        JobSortField::Customer => (
            Some(doc! { "$toLower": "$customer_name" }),
            doc! { SORT_VALUE: direction },
        ),
        // Whether the day is missing comes first and always ascending, so those jobs are last.
        JobSortField::Due => (
            Some(doc! { "$eq": [{ "$ifNull": ["$promised_ready_at", Bson::Null] }, Bson::Null] }),
            doc! { SORT_VALUE: 1, "promised_ready_at": direction },
        ),
    };
    order.extend(newest_change);
    let mut stages = Vec::new();
    if let Some(value) = worked_out {
        stages.push(doc! { "$addFields": { SORT_VALUE: value } });
    }
    stages.push(doc! { "$sort": order });
    stages
}

/// The SQLite `ORDER BY` for `sort`; see [`mongo_order`]. `lower` folds English letters only,
/// like `$toLower`.
fn sqlite_order(sort: Option<JobSort>) -> String {
    let newest_change = "updated_at DESC, key DESC";
    let Some(JobSort { field, direction }) = sort else {
        return newest_change.to_string();
    };
    let direction = match direction {
        JobSortDirection::Asc => "ASC",
        JobSortDirection::Desc => "DESC",
    };
    let column = match field {
        JobSortField::Ticket => "ticket_number",
        JobSortField::Created => "created_at",
        JobSortField::Customer => "lower(customer_name)",
        JobSortField::Due => "promised_ready_at IS NULL, promised_ready_at",
    };
    format!("{column} {direction}, {newest_change}")
}

/// Which jobs a list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::modules::job_tickets) enum Shown {
    Live,
    /// Only the jobs deleted with a reason.
    Deleted,
}

/// Up to `limit` jobs matching `filter` after the first `skip`, in the order `sort` asks for
/// (newest change first when `None`), and how many match in all.
pub(in crate::modules::job_tickets) async fn list<T: JobTicket>(
    db: &Db,
    shown: Shown,
    filter: Document,
    sort: Option<JobSort>,
    skip: u64,
    limit: u64,
) -> AppResult<(Vec<T>, u64)> {
    match db {
        Db::Mongo(db) => {
            let mut effective_filter = filter;
            match shown {
                Shown::Live => effective_filter.insert("deleted_at", doc! { "$exists": false }),
                Shown::Deleted => effective_filter.insert("deletion", doc! { "$exists": true }),
            };

            let total = tickets::<T>(db)
                .count_documents(effective_filter.clone())
                .await?;

            let mut pipeline = vec![doc! { "$match": effective_filter }];
            pipeline.extend(mongo_order(sort));
            pipeline.push(doc! { "$skip": skip as i64 });
            pipeline.push(doc! { "$limit": limit as i64 });
            pipeline.push(doc! { "$unset": SORT_VALUE });
            let mut cursor = tickets::<T>(db).aggregate(pipeline).await?;

            let mut items = Vec::new();
            while let Some(document) = cursor.try_next().await? {
                items.push(bson::deserialize_from_document(document)?);
            }
            Ok((items, total))
        }
        Db::Sqlite(pool) => {
            let SqlFilter {
                clause: where_clause,
                bindings,
            } = where_clause_of(shown, &filter);

            let count_sql = format!(
                "SELECT COUNT(*) as total FROM {} WHERE {where_clause}",
                T::TABLE
            );
            let mut count_query = sqlx::query(&count_sql);
            for b in &bindings {
                count_query = count_query.bind(b);
            }
            let count_row = count_query.fetch_one(pool).await?;
            let total: i64 = count_row.get("total");

            let select_sql = format!(
                "SELECT * FROM {} WHERE {where_clause} ORDER BY {} LIMIT ? OFFSET ?",
                T::TABLE,
                sqlite_order(sort)
            );
            let mut select_query = sqlx::query(&select_sql);
            for b in &bindings {
                select_query = select_query.bind(b);
            }
            select_query = select_query.bind(limit as i64).bind(skip as i64);

            let rows = select_query.fetch_all(pool).await?;
            let mut items = Vec::with_capacity(rows.len());
            for row in rows {
                items.push(T::from_row(&row)?);
            }
            Ok((items, total as u64))
        }
    }
}

/// Marks the job as billed by one invoice, in one write: sets the invoice key and number and,
/// when `handed_back` is given, hands the job back at that moment (billing with an immediate
/// hand-over): status `delivered` and its time.
/// Only a job that is not billed yet is changed, so of two sales racing for the same job one gets
/// `None` back. `None` also means the job does not exist.
pub(in crate::modules::job_tickets) async fn stamp_billed<T: JobTicket>(
    db: &Db,
    key: &str,
    invoice_key: &str,
    invoice_number: &str,
    handed_back: Option<BsonDateTime>,
) -> AppResult<Option<T>> {
    match db {
        Db::Mongo(db) => {
            let mut set = doc! {
                "billed_invoice_key": invoice_key,
                "billed_invoice_number": invoice_number,
                "updated_at": BsonDateTime::now(),
            };
            if let Some(at) = handed_back {
                set.insert("status", "delivered");
                set.insert("delivered_at", at);
            }
            Ok(tickets::<T>(db)
                .find_one_and_update(
                    doc! {
                        "key": key,
                        "deleted_at": { "$exists": false },
                        "billed_invoice_key": Bson::Null,
                    },
                    doc! { "$set": set, "$inc": { "version": 1 } },
                )
                .return_document(ReturnDocument::After)
                .await?)
        }
        Db::Sqlite(pool) => {
            let mut sql = format!(
                "UPDATE {} SET billed_invoice_key = ?, billed_invoice_number = ?",
                T::TABLE
            );
            if handed_back.is_some() {
                sql.push_str(", status = 'delivered', delivered_at = ?");
            }
            sql.push_str(
                ", version = version + 1, updated_at = ? \
                 WHERE key = ? AND deleted_at IS NULL AND billed_invoice_key IS NULL",
            );
            let mut query = sqlx::query(&sql).bind(invoice_key).bind(invoice_number);
            if let Some(at) = &handed_back {
                query = query.bind(bson_to_iso(at));
            }
            let res = query.bind(now_utc_iso()).bind(key).execute(pool).await?;
            if res.rows_affected() == 0 {
                return Ok(None);
            }
            find_by_key(db, key).await
        }
    }
}

/// While the job still names `invoice_key` (so voiding an old invoice never touches the mark of a
/// newer one), removes the billing mark and, when the job was handed back, makes it `ready` with no
/// hand-back time, in one write. Does nothing to a deleted job or one that names another invoice.
pub(in crate::modules::job_tickets) async fn undo_billing<T: JobTicket>(
    db: &Db,
    key: &str,
    invoice_key: &str,
) -> AppResult<()> {
    match db {
        Db::Mongo(db) => {
            let handed_back = doc! { "$eq": ["$status", "delivered"] };
            let reopen = vec![doc! {
                "$set": {
                    "status": { "$cond": [handed_back.clone(), "ready", "$status"] },
                    "delivered_at": { "$cond": [handed_back, Bson::Null, "$delivered_at"] },
                    "billed_invoice_key": Bson::Null,
                    "billed_invoice_number": Bson::Null,
                    "updated_at": BsonDateTime::now(),
                    "version": { "$add": ["$version", 1] },
                },
            }];
            tickets::<T>(db)
                .find_one_and_update(
                    doc! {
                        "key": key,
                        "deleted_at": { "$exists": false },
                        "billed_invoice_key": invoice_key,
                    },
                    reopen,
                )
                .await?;
        }
        Db::Sqlite(pool) => {
            // Every right-hand side reads the row as it was before this statement.
            sqlx::query(&format!(
                "UPDATE {} SET billed_invoice_key = NULL, billed_invoice_number = NULL, \
                 status = CASE WHEN status = 'delivered' THEN 'ready' ELSE status END, \
                 delivered_at = CASE WHEN status = 'delivered' THEN NULL ELSE delivered_at END, \
                 version = version + 1, updated_at = ? \
                 WHERE key = ? AND deleted_at IS NULL AND billed_invoice_key = ?",
                T::TABLE
            ))
            .bind(now_utc_iso())
            .bind(key)
            .bind(invoice_key)
            .execute(pool)
            .await?;
        }
    }
    Ok(())
}

/// Writes the change if nobody changed the job since `expected_version`. `None` when it had
/// changed or is gone.
pub(in crate::modules::job_tickets) async fn update<T: JobTicket>(
    unit: impl Into<Unit<'_>>,
    id: ObjectId,
    expected_version: i64,
    set_doc: Document,
) -> AppResult<Option<T>> {
    let mut unit = unit.into();
    match unit.backend().await? {
        Backend::Mongo(db, session) => Ok(crate::in_session!(
            tickets::<T>(db)
                .find_one_and_update(
                    doc! {
                        "_id": id,
                        "version": expected_version,
                        "deleted_at": { "$exists": false },
                    },
                    doc! { "$set": set_doc, "$inc": { "version": 1 } },
                )
                .return_document(ReturnDocument::After),
            session
        )?),
        Backend::Sqlite(mut conn) => {
            let id_hex = id.to_hex();
            let mut assignments = vec![
                "version = version + 1".to_string(),
                "updated_at = ?".to_string(),
            ];
            let now_iso = now_utc_iso();
            let mut bindings: Vec<Option<String>> = vec![Some(now_iso)];

            for (k, v) in set_doc.iter() {
                if k == "updated_at" {
                    continue;
                }
                match v {
                    Bson::Null => {
                        assignments.push(format!("{k} = NULL"));
                    }
                    Bson::String(s) => {
                        assignments.push(format!("{k} = ?"));
                        bindings.push(Some(s.clone()));
                    }
                    Bson::Int32(i) => {
                        assignments.push(format!("{k} = ?"));
                        bindings.push(Some(i.to_string()));
                    }
                    Bson::Int64(i) => {
                        assignments.push(format!("{k} = ?"));
                        bindings.push(Some(i.to_string()));
                    }
                    Bson::Double(f) => {
                        assignments.push(format!("{k} = ?"));
                        bindings.push(Some(f.to_string()));
                    }
                    Bson::Array(_) | Bson::Document(_) => {
                        // `items`, `frames`, `one_line` and `deletion` are JSON columns.
                        assignments.push(format!("{k} = ?"));
                        bindings.push(Some(serde_json::to_string(v).map_err(|err| {
                            AppError::internal(format!(
                                "{} {k} does not serialize: {err}",
                                T::TABLE
                            ))
                        })?));
                    }
                    Bson::DateTime(at) => {
                        assignments.push(format!("{k} = ?"));
                        bindings.push(Some(bson_to_iso(at)));
                    }
                    other => {
                        return Err(AppError::internal(format!(
                            "{} {k} cannot store {other:?}",
                            T::TABLE
                        )));
                    }
                }
            }

            let sql = format!(
                "UPDATE {} SET {} WHERE id = ? AND version = ? AND deleted_at IS NULL",
                T::TABLE,
                assignments.join(", ")
            );
            let mut query = sqlx::query(&sql);
            for b in bindings {
                query = query.bind(b);
            }
            let res = query
                .bind(&id_hex)
                .bind(expected_version)
                .execute(&mut *conn)
                .await?;

            if res.rows_affected() == 0 {
                return Ok(None);
            }

            // By id alone: the change may be the one that deletes the job.
            let row = sqlx::query(&format!("SELECT * FROM {} WHERE id = ?", T::TABLE))
                .bind(&id_hex)
                .fetch_one(&mut *conn)
                .await?;
            Ok(Some(T::from_row(&row)?))
        }
    }
}

/// The SQL form of the filters `service::list_filter` builds.
fn where_clause_of(shown: Shown, filter: &Document) -> SqlFilter {
    let mut conditions = vec![
        match shown {
            Shown::Live => "deleted_at IS NULL",
            Shown::Deleted => "deletion IS NOT NULL",
        }
        .to_string(),
    ];
    let mut bindings = Vec::new();
    for clause in filter.get_array("$and").into_iter().flatten() {
        let clause = clause.as_document().expect("a filter clause is a document");
        add_condition(clause, &mut conditions, &mut bindings);
    }
    SqlFilter {
        clause: conditions.join(" AND "),
        bindings,
    }
}

fn add_condition(clause: &Document, conditions: &mut Vec<String>, bindings: &mut Vec<String>) {
    if let Ok(alternatives) = clause.get_array("$or") {
        let mut matches = Vec::new();
        for alternative in alternatives.iter().filter_map(Bson::as_document) {
            for (column, wanted) in alternative {
                if let Bson::String(exact) = wanted {
                    matches.push(format!("{column} = ?"));
                    bindings.push(exact.clone());
                } else if column == "customer_phone"
                    && let Some(Bson::RegularExpression(regex)) =
                        wanted.as_document().and_then(|clause| clause.get("$regex"))
                {
                    matches.push(format!("{column} REGEXP ?"));
                    bindings.push(regexp_pattern(regex));
                } else if let Some(pattern) = wanted.as_document().and_then(like_pattern) {
                    matches.push(format!("{column} LIKE ? ESCAPE '\\'"));
                    bindings.push(pattern);
                }
            }
        }
        conditions.push(format!("({})", matches.join(" OR ")));
        return;
    }
    for (column, wanted) in clause {
        if let Bson::String(exact) = wanted {
            conditions.push(format!("{column} = ?"));
            bindings.push(exact.clone());
            continue;
        }
        let range = wanted
            .as_document()
            .expect("a list filter compares with a text or a range");
        for (operator, bound) in range {
            match (operator.as_str(), bound) {
                ("$in", Bson::Array(allowed)) => {
                    conditions.push(format!(
                        "{column} IN ({})",
                        vec!["?"; allowed.len()].join(", ")
                    ));
                    let allowed = allowed.iter().filter_map(Bson::as_str);
                    bindings.extend(allowed.map(str::to_string));
                }
                ("$gte", Bson::DateTime(at)) => {
                    conditions.push(format!("{column} >= ?"));
                    bindings.push(bson_to_iso(at));
                }
                ("$lt", Bson::DateTime(at)) => {
                    conditions.push(format!("{column} < ?"));
                    bindings.push(bson_to_iso(at));
                }
                ("$lt", Bson::String(day)) => {
                    conditions.push(format!("{column} < ?"));
                    bindings.push(day.clone());
                }
                ("$gte", Bson::String(day)) => {
                    conditions.push(format!("{column} >= ?"));
                    bindings.push(day.clone());
                }
                ("$lte", Bson::String(day)) => {
                    conditions.push(format!("{column} <= ?"));
                    bindings.push(day.clone());
                }
                _ => unreachable!("a job list never filters with {operator}"),
            }
        }
    }
}
