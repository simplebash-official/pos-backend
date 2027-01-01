use super::clients_sqlite::derive_username;
use super::clients_sqlite::migrate_cash_movements;
use super::clients_sqlite::migrate_payments_without_invoice;
use super::clients_sqlite::migrate_to_stock_batches;
use super::clients_sqlite::table_columns;

use sqlx::{Executor, SqlitePool};

/// Applies incremental migrations for legacy databases (e.g., removing deprecated columns).
pub async fn migrate_schema(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    // `suppliers.contact_persons` arrived with multiple contact persons support.
    let supplier_cols = table_columns(pool, "suppliers").await?;
    if !supplier_cols.is_empty() && !supplier_cols.iter().any(|c| c == "contact_persons") {
        tracing::info!("Migrating 'suppliers' table: adding 'contact_persons' column");
        pool.execute("ALTER TABLE suppliers ADD COLUMN contact_persons TEXT NOT NULL DEFAULT '[]'")
            .await?;
        let rows: Vec<(String, String, String, Option<String>)> = sqlx::query_as(
            "SELECT key, contact_person, primary_phone, secondary_phone FROM suppliers WHERE contact_person != '' AND primary_phone != ''"
        )
        .fetch_all(pool)
        .await?;
        for (key, contact, primary, secondary) in rows {
            let mut phones = vec![primary];
            if let Some(sec) = secondary
                && !sec.trim().is_empty()
            {
                phones.push(sec);
            }
            let contact_persons = vec![serde_json::json!({
                "name": contact,
                "phoneNumbers": phones,
            })];
            let json =
                serde_json::to_string(&contact_persons).expect("contact persons serialise to JSON");
            sqlx::query("UPDATE suppliers SET contact_persons = ? WHERE key = ?")
                .bind(json)
                .bind(key)
                .execute(pool)
                .await?;
        }
    }
    // Service items (sold without counting stock) arrived after warranties.
    let product_cols = table_columns(pool, "products").await?;
    if !product_cols.is_empty() && !product_cols.iter().any(|c| c == "is_service") {
        tracing::info!("Migrating 'products' table: adding the service item columns");
        pool.execute("ALTER TABLE products ADD COLUMN is_service INTEGER NOT NULL DEFAULT 0")
            .await?;
        pool.execute("ALTER TABLE products ADD COLUMN service_price_cents INTEGER")
            .await?;
    }
    // `categories.warranty_template` arrived with warranty records.
    let category_cols = table_columns(pool, "categories").await?;
    if !category_cols.is_empty() && !category_cols.iter().any(|c| c == "warranty_template") {
        tracing::info!("Migrating 'categories' table: adding 'warranty_template' column");
        pool.execute("ALTER TABLE categories ADD COLUMN warranty_template TEXT")
            .await?;
    }
    // `warranties.claimed_quantity` arrived with partial warranty claims.
    let warranty_cols = table_columns(pool, "warranties").await?;
    if !warranty_cols.is_empty() && !warranty_cols.iter().any(|c| c == "claimed_quantity") {
        tracing::info!("Migrating 'warranties' table: adding 'claimed_quantity' column");
        pool.execute(
            "ALTER TABLE warranties ADD COLUMN claimed_quantity INTEGER NOT NULL DEFAULT 0",
        )
        .await?;
    }
    // `warranty_claims.quantity` arrived with partial warranty claims.
    let claim_cols = table_columns(pool, "warranty_claims").await?;
    if !claim_cols.is_empty() && !claim_cols.iter().any(|c| c == "quantity") {
        tracing::info!("Migrating 'warranty_claims' table: adding 'quantity' column");
        pool.execute("ALTER TABLE warranty_claims ADD COLUMN quantity INTEGER NOT NULL DEFAULT 1")
            .await?;
    }
    if !claim_cols.is_empty() && !claim_cols.iter().any(|c| c == "conditions") {
        tracing::info!("Migrating 'warranty_claims' table: adding 'conditions' column");
        pool.execute(
            "ALTER TABLE warranty_claims ADD COLUMN conditions TEXT NOT NULL DEFAULT '[]'",
        )
        .await?;
    }
    // Warranties and claims on print work arrived with print job items. All optional.
    for (table, existing, columns) in [
        (
            "warranties",
            &warranty_cols,
            &["print_job_key", "print_job_item_key"][..],
        ),
        (
            "warranty_claims",
            &claim_cols,
            &[
                "paid_print_job_key",
                "paid_print_job_number",
                "rework_print_job_key",
                "rework_print_job_number",
            ][..],
        ),
    ] {
        if existing.is_empty() {
            continue;
        }
        for column in columns {
            if !existing.iter().any(|c| c == column) {
                tracing::info!("Migrating '{table}' table: adding '{column}' column");
                pool.execute(format!("ALTER TABLE {table} ADD COLUMN {column} TEXT").as_str())
                    .await?;
            }
        }
    }
    // A ready-made service can remember what it usually costs the shop. Optional.
    for (table, column) in [
        ("repair_service_templates", "labor_cost_cents"),
        ("print_service_templates", "unit_cost_cents"),
    ] {
        let columns = table_columns(pool, table).await?;
        if !columns.is_empty() && !columns.iter().any(|c| c == column) {
            tracing::info!("Migrating '{table}' table: adding '{column}' column");
            pool.execute(format!("ALTER TABLE {table} ADD COLUMN {column} INTEGER").as_str())
                .await?;
        }
    }
    // `print_jobs.frames` (the frames a framing job asks for) arrived with the frame size list.
    let print_job_cols = table_columns(pool, "print_jobs").await?;
    if !print_job_cols.is_empty() && !print_job_cols.iter().any(|c| c == "frames") {
        tracing::info!("Migrating 'print_jobs' table: adding 'frames' column");
        pool.execute("ALTER TABLE print_jobs ADD COLUMN frames JSON")
            .await?;
    }
    // `one_line` ("Print as one line") arrived on repairs and print jobs.
    for table in ["repairs", "print_jobs"] {
        let columns = table_columns(pool, table).await?;
        if !columns.is_empty() && !columns.iter().any(|c| c == "one_line") {
            tracing::info!("Migrating '{table}' table: adding 'one_line' column");
            pool.execute(format!("ALTER TABLE {table} ADD COLUMN one_line JSON").as_str())
                .await?;
        }
    }
    // `deletion` (who deleted a job, when and why) arrived on repairs and print jobs.
    for table in ["repairs", "print_jobs"] {
        let columns = table_columns(pool, table).await?;
        if !columns.is_empty() && !columns.iter().any(|c| c == "deletion") {
            tracing::info!("Migrating '{table}' table: adding 'deletion' column");
            pool.execute(format!("ALTER TABLE {table} ADD COLUMN deletion JSON").as_str())
                .await?;
        }
    }
    // The two advance cash buckets arrived with customer advances.
    let session_cols = table_columns(pool, "register_sessions").await?;
    for column in [
        "total_cash_advances_cents",
        "total_cash_advance_refunds_cents",
    ] {
        if !session_cols.is_empty() && !session_cols.iter().any(|c| c == column) {
            tracing::info!("Migrating 'register_sessions' table: adding '{column}' column");
            pool.execute(
                format!(
                    "ALTER TABLE register_sessions ADD COLUMN {column} INTEGER NOT NULL DEFAULT 0"
                )
                .as_str(),
            )
            .await?;
        }
    }
    // `invoices.advance_cents` arrived with applying a customer's advance to a bill.
    let invoice_cols = table_columns(pool, "invoices").await?;
    if !invoice_cols.is_empty() && !invoice_cols.iter().any(|c| c == "advance_cents") {
        tracing::info!("Migrating 'invoices' table: adding 'advance_cents' column");
        pool.execute("ALTER TABLE invoices ADD COLUMN advance_cents INTEGER NOT NULL DEFAULT 0")
            .await?;
    }
    // `payments.advance_key` arrived with applying a customer's advance to a bill.
    let payment_cols = table_columns(pool, "payments").await?;
    if !payment_cols.is_empty() && !payment_cols.iter().any(|c| c == "advance_key") {
        tracing::info!("Migrating 'payments' table: adding 'advance_key' column");
        pool.execute("ALTER TABLE payments ADD COLUMN advance_key TEXT")
            .await?;
    }
    // Created here, not in the schema file, because an older database has the table without the
    // column until the step above has run.
    if !payment_cols.is_empty() {
        pool.execute(
            "CREATE INDEX IF NOT EXISTS idx_payments_advance_key ON payments(advance_key)",
        )
        .await?;
    }
    // `credit_notes.resolution` arrived with resolving a credit note held for inspection.
    let credit_note_cols = table_columns(pool, "credit_notes").await?;
    if !credit_note_cols.is_empty() && !credit_note_cols.iter().any(|c| c == "resolution") {
        tracing::info!("Migrating 'credit_notes' table: adding 'resolution' column");
        pool.execute("ALTER TABLE credit_notes ADD COLUMN resolution JSON")
            .await?;
    }
    // `item_description` (what the money was spent on or received for) arrived on expenses, regular
    // bills and incomes.
    for table in ["expenses", "recurring_expenses", "incomes"] {
        let columns = table_columns(pool, table).await?;
        if !columns.is_empty() && !columns.iter().any(|c| c == "item_description") {
            tracing::info!("Migrating '{table}' table: adding 'item_description' column");
            pool.execute(format!("ALTER TABLE {table} ADD COLUMN item_description TEXT").as_str())
                .await?;
        }
    }
    // Expenses and their payments became editable and deletable: who deleted them and why.
    for table in ["expenses", "expense_payments"] {
        let columns = table_columns(pool, table).await?;
        for column in ["deleted_at", "deleted_by_name_snapshot", "delete_reason"] {
            if !columns.is_empty() && !columns.iter().any(|c| c == column) {
                tracing::info!("Migrating '{table}' table: adding '{column}' column");
                pool.execute(format!("ALTER TABLE {table} ADD COLUMN {column} TEXT").as_str())
                    .await?;
            }
        }
    }
    // `cash_movements.receipt_key` arrived with supplier receipts too.
    let movement_cols = table_columns(pool, "cash_movements").await?;
    if !movement_cols.is_empty() && !movement_cols.iter().any(|c| c == "receipt_key") {
        tracing::info!("Migrating 'cash_movements' table: adding 'receipt_key' column");
        pool.execute("ALTER TABLE cash_movements ADD COLUMN receipt_key TEXT")
            .await?;
    }
    // `purchases.receipt_key` arrived with supplier receipts. Added nullable (SQLite cannot add
    // a NOT NULL column without a default); `migrate_purchases_to_receipts` fills it.
    let purchase_cols = table_columns(pool, "purchases").await?;
    if !purchase_cols.is_empty() && !purchase_cols.iter().any(|c| c == "receipt_key") {
        tracing::info!("Migrating 'purchases' table: adding 'receipt_key' column");
        pool.execute("ALTER TABLE purchases ADD COLUMN receipt_key TEXT")
            .await?;
    }
    // `receipt_charges.description` (what an "other" charge is) arrived after the table itself.
    let charge_cols = table_columns(pool, "receipt_charges").await?;
    if !charge_cols.is_empty() && !charge_cols.iter().any(|c| c == "description") {
        tracing::info!("Migrating 'receipt_charges' table: adding 'description' column");
        pool.execute("ALTER TABLE receipt_charges ADD COLUMN description TEXT")
            .await?;
    }
    // `users.email` arrived with admin password reset support.
    let user_cols = table_columns(pool, "users").await?;
    if !user_cols.is_empty() && !user_cols.iter().any(|c| c == "email") {
        tracing::info!("Migrating 'users' table: adding 'email' column");
        pool.execute("ALTER TABLE users ADD COLUMN email TEXT")
            .await?;
    }
    // `password_reset_tokens` table for admin password reset.
    pool.execute(
        r#"CREATE TABLE IF NOT EXISTS password_reset_tokens (
            key TEXT PRIMARY KEY,
            id TEXT NOT NULL,
            user_key TEXT NOT NULL,
            token_hash TEXT NOT NULL UNIQUE,
            expires_at TEXT NOT NULL,
            used_at TEXT,
            created_at TEXT NOT NULL,
            FOREIGN KEY(user_key) REFERENCES users(key) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS idx_password_reset_tokens_token_hash ON password_reset_tokens(token_hash);
        CREATE INDEX IF NOT EXISTS idx_password_reset_tokens_user_key ON password_reset_tokens(user_key);"#,
    )
    .await?;
    // A purchase line is priced by its total (`line_total_cents`, the supplier's lot price) with
    // its share of the receipt's extra charges beside it; the per-unit `unit_cost_cents` is gone,
    // so the line has one source of truth. Existing lines get quantity x unit cost and no share.
    // The sync triggers name columns, so they are dropped for the change and `install_triggers`
    // puts them back right after; the rewrite is not uploaded.
    let purchase_cols = table_columns(pool, "purchases").await?;
    if purchase_cols.iter().any(|c| c == "unit_cost_cents") {
        tracing::info!("Migrating 'purchases' table: unit cost to line total");
        let mut tx = pool.begin().await?;
        let triggers: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM sqlite_master WHERE type = 'trigger' AND name LIKE 'sync\\_%' ESCAPE '\\'",
        )
        .fetch_all(&mut *tx)
        .await?;
        for trigger in triggers {
            tx.execute(format!("DROP TRIGGER IF EXISTS \"{trigger}\"").as_str())
                .await?;
        }
        if !purchase_cols.iter().any(|c| c == "line_total_cents") {
            tx.execute(
                "ALTER TABLE purchases ADD COLUMN line_total_cents INTEGER NOT NULL DEFAULT 0",
            )
            .await?;
            tx.execute(
                "ALTER TABLE purchases ADD COLUMN charges_share_cents INTEGER NOT NULL DEFAULT 0",
            )
            .await?;
        }
        tx.execute("UPDATE purchases SET line_total_cents = quantity * unit_cost_cents")
            .await?;
        tx.execute("ALTER TABLE purchases DROP COLUMN unit_cost_cents")
            .await?;
        tx.commit().await?;
    }

    // Check if 'login_sessions' table has a legacy 'user_id' column from earlier revisions
    let columns: Vec<(i32, String)> =
        sqlx::query_as("SELECT cid, name FROM pragma_table_info('login_sessions')")
            .fetch_all(pool)
            .await?;

    if columns.iter().any(|(_, name)| name == "user_id") {
        tracing::info!("Migrating legacy column 'user_id' from 'login_sessions' table");
        pool.execute("ALTER TABLE login_sessions DROP COLUMN user_id")
            .await?;
    }

    // `sync_state.outbox_epoch` (see `sync_capture::ensure_state`) arrived after
    // the table did.
    let sync_state_cols: Vec<(i32, String)> =
        sqlx::query_as("SELECT cid, name FROM pragma_table_info('sync_state')")
            .fetch_all(pool)
            .await?;
    if !sync_state_cols.is_empty() && !sync_state_cols.iter().any(|(_, n)| n == "outbox_epoch") {
        pool.execute("ALTER TABLE sync_state ADD COLUMN outbox_epoch TEXT")
            .await?;
    }

    migrate_users_to_usernames(pool).await?;
    migrate_login_sessions_to_usernames(pool).await?;

    // `users.preferences_json` (per-login UI preferences) arrived after the table did.
    let user_cols: Vec<(i32, String)> =
        sqlx::query_as("SELECT cid, name FROM pragma_table_info('users')")
            .fetch_all(pool)
            .await?;
    if !user_cols.is_empty() && !user_cols.iter().any(|(_, n)| n == "preferences_json") {
        tracing::info!("Migrating 'users' table: adding 'preferences_json' column");
        pool.execute("ALTER TABLE users ADD COLUMN preferences_json TEXT")
            .await?;
    }
    if !user_cols.is_empty() && !user_cols.iter().any(|(_, n)| n == "pin_hash") {
        tracing::info!("Migrating 'users' table: adding 'pin_hash' column");
        pool.execute("ALTER TABLE users ADD COLUMN pin_hash TEXT")
            .await?;
    }

    let invoice_cols = table_columns(pool, "invoices").await?;
    if !invoice_cols.is_empty() && !invoice_cols.iter().any(|n| n == "session_key") {
        tracing::info!("Migrating 'invoices' table: adding 'session_key' column");
        pool.execute("ALTER TABLE invoices ADD COLUMN session_key TEXT")
            .await?;
        pool.execute(
            "CREATE INDEX IF NOT EXISTS idx_invoices_session_key ON invoices(session_key)",
        )
        .await?;
    }

    let payment_cols = table_columns(pool, "payments").await?;
    if !payment_cols.is_empty() && !payment_cols.iter().any(|n| n == "session_key") {
        tracing::info!("Migrating 'payments' table: adding 'session_key' column");
        pool.execute("ALTER TABLE payments ADD COLUMN session_key TEXT")
            .await?;
        pool.execute(
            "CREATE INDEX IF NOT EXISTS idx_payments_session_key ON payments(session_key)",
        )
        .await?;
    }

    let credit_note_cols = table_columns(pool, "credit_notes").await?;
    if !credit_note_cols.is_empty() && !credit_note_cols.iter().any(|n| n == "session_key") {
        tracing::info!("Migrating 'credit_notes' table: adding 'session_key' column");
        pool.execute("ALTER TABLE credit_notes ADD COLUMN session_key TEXT")
            .await?;
        pool.execute(
            "CREATE INDEX IF NOT EXISTS idx_credit_notes_session_key ON credit_notes(session_key)",
        )
        .await?;
    }

    let shop_profile_cols = table_columns(pool, "shop_profiles").await?;
    if !shop_profile_cols.is_empty()
        && !shop_profile_cols
            .iter()
            .any(|n| n == "allow_shared_user_sessions")
    {
        tracing::info!(
            "Migrating 'shop_profiles' table: adding 'allow_shared_user_sessions' column"
        );
        pool
            .execute("ALTER TABLE shop_profiles ADD COLUMN allow_shared_user_sessions INTEGER NOT NULL DEFAULT 0")
            .await?;
    }
    if !shop_profile_cols.is_empty()
        && !shop_profile_cols
            .iter()
            .any(|n| n == "allow_staff_multi_device_sessions")
    {
        tracing::info!(
            "Migrating 'shop_profiles' table: adding 'allow_staff_multi_device_sessions' column"
        );
        pool
            .execute("ALTER TABLE shop_profiles ADD COLUMN allow_staff_multi_device_sessions INTEGER NOT NULL DEFAULT 0")
            .await?;
    }
    if !shop_profile_cols.is_empty()
        && !shop_profile_cols
            .iter()
            .any(|n| n == "print_outstanding_bills")
    {
        tracing::info!("Migrating 'shop_profiles' table: adding 'print_outstanding_bills' column");
        pool.execute(
            "ALTER TABLE shop_profiles ADD COLUMN print_outstanding_bills INTEGER NOT NULL DEFAULT 0",
        )
        .await?;
    }
    if !shop_profile_cols.is_empty()
        && !shop_profile_cols
            .iter()
            .any(|n| n == "job_receipt_terms_text")
    {
        tracing::info!("Migrating 'shop_profiles' table: adding 'job_receipt_terms_text' column");
        pool.execute(
            "ALTER TABLE shop_profiles ADD COLUMN job_receipt_terms_text TEXT NOT NULL DEFAULT ''",
        )
        .await?;
    }
    if !shop_profile_cols.is_empty()
        && !shop_profile_cols
            .iter()
            .any(|n| n == "uncollected_after_days")
    {
        tracing::info!("Migrating 'shop_profiles' table: adding 'uncollected_after_days' column");
        pool.execute("ALTER TABLE shop_profiles ADD COLUMN uncollected_after_days INTEGER")
            .await?;
    }
    if !shop_profile_cols.is_empty()
        && !shop_profile_cols
            .iter()
            .any(|n| n == "daily_sales_goal_cents")
    {
        tracing::info!("Migrating 'shop_profiles' table: adding 'daily_sales_goal_cents' column");
        pool.execute("ALTER TABLE shop_profiles ADD COLUMN daily_sales_goal_cents INTEGER")
            .await?;
    }
    if !shop_profile_cols.is_empty() && !shop_profile_cols.iter().any(|n| n == "updated_by_device")
    {
        pool.execute("ALTER TABLE shop_profiles ADD COLUMN updated_by_device TEXT")
            .await?;
    }
    if !shop_profile_cols.is_empty() && !shop_profile_cols.iter().any(|n| n == "deleted_at") {
        pool.execute("ALTER TABLE shop_profiles ADD COLUMN deleted_at TEXT")
            .await?;
    }
    if !shop_profile_cols.is_empty() {
        // Legacy writes wrote `key` ("main") into `shop_profiles.id`; sync requires a unique 24-hex ObjectId.
        pool.execute(
            "UPDATE shop_profiles SET id = lower(hex(randomblob(12))) WHERE key = 'main' AND (id = 'main' OR length(id) != 24)",
        )
        .await?;
    }

    // Check if 'generated_documents' table is missing required columns from earlier schema versions
    let gen_doc_cols: Vec<(i32, String)> =
        sqlx::query_as("SELECT cid, name FROM pragma_table_info('generated_documents')")
            .fetch_all(pool)
            .await?;

    if !gen_doc_cols.is_empty() {
        if !gen_doc_cols.iter().any(|(_, name)| name == "entity_key") {
            tracing::info!(
                "Migrating 'generated_documents' table: adding missing 'entity_key' column"
            );
            pool.execute(
                "ALTER TABLE generated_documents ADD COLUMN entity_key TEXT NOT NULL DEFAULT ''",
            )
            .await?;
        }
        if !gen_doc_cols.iter().any(|(_, name)| name == "document_type") {
            tracing::info!(
                "Migrating 'generated_documents' table: adding missing 'document_type' column"
            );
            pool.execute(
                "ALTER TABLE generated_documents ADD COLUMN document_type TEXT NOT NULL DEFAULT ''",
            )
            .await?;
        }
        if !gen_doc_cols
            .iter()
            .any(|(_, name)| name == "file_size_bytes")
        {
            tracing::info!(
                "Migrating 'generated_documents' table: adding missing 'file_size_bytes' column"
            );
            pool
                .execute(
                    "ALTER TABLE generated_documents ADD COLUMN file_size_bytes INTEGER NOT NULL DEFAULT 0",
                )
                .await?;
        }
        // Which design rendered the PDF (nullable: rows from before designs
        // were recorded keep NULL).
        for column in [
            "template_ref TEXT",
            "template_title TEXT",
            "template_version INTEGER",
        ] {
            let name = column.split(' ').next().expect("column name");
            if !gen_doc_cols.iter().any(|(_, existing)| existing == name) {
                tracing::info!("Migrating 'generated_documents' table: adding '{name}' column");
                pool.execute(
                    format!("ALTER TABLE generated_documents ADD COLUMN {column}").as_str(),
                )
                .await?;
            }
        }
        pool
            .execute(
                "CREATE INDEX IF NOT EXISTS idx_generated_documents_lookup ON generated_documents(entity_key, document_type, created_at DESC)",
            )
            .await?;
    }

    // Per-design option values a shop saved (`family -> key -> value`).
    let settings_cols = table_columns(pool, "document_template_settings").await?;
    if !settings_cols.is_empty() && !settings_cols.iter().any(|n| n == "options") {
        tracing::info!("Migrating 'document_template_settings' table: adding 'options' column");
        pool.execute(
            "ALTER TABLE document_template_settings ADD COLUMN options TEXT NOT NULL DEFAULT '{}'",
        )
        .await?;
    }

    // `quotations` was first created without the sync columns. The capture triggers
    // (`sync_capture::install_triggers`) read `NEW.version`, so every write to the
    // table would fail if these were missing: unlike the best-effort ALTERs above,
    // an error here is propagated.
    let quotation_cols: Vec<(i32, String)> =
        sqlx::query_as("SELECT cid, name FROM pragma_table_info('quotations')")
            .fetch_all(pool)
            .await?;
    if !quotation_cols.is_empty() {
        for (column, ddl) in [
            (
                "version",
                "ALTER TABLE quotations ADD COLUMN version INTEGER NOT NULL DEFAULT 1",
            ),
            (
                "deleted_at",
                "ALTER TABLE quotations ADD COLUMN deleted_at TEXT",
            ),
            (
                "updated_by_device",
                "ALTER TABLE quotations ADD COLUMN updated_by_device TEXT",
            ),
            (
                "fulfilled_by_invoice_key",
                "ALTER TABLE quotations ADD COLUMN fulfilled_by_invoice_key TEXT",
            ),
            (
                "fulfilled_at",
                "ALTER TABLE quotations ADD COLUMN fulfilled_at TEXT",
            ),
            (
                "has_out_of_stock_items",
                "ALTER TABLE quotations ADD COLUMN has_out_of_stock_items INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "reopened_count",
                "ALTER TABLE quotations ADD COLUMN reopened_count INTEGER NOT NULL DEFAULT 0",
            ),
        ] {
            if !quotation_cols.iter().any(|(_, name)| name == column) {
                tracing::info!("Migrating 'quotations' table: adding '{column}' column");
                pool.execute(ddl).await?;
            }
        }
    }

    migrate_to_stock_batches(pool).await?;
    migrate_cash_movements(pool).await?;
    migrate_payments_without_invoice(pool).await?;
    // Reversals and manager overrides arrived after typed movements did.
    let movement_columns = table_columns(pool, "cash_movements").await?;
    if !movement_columns.is_empty() {
        for (column, ddl) in [
            (
                "approval_reason",
                "ALTER TABLE cash_movements ADD COLUMN approval_reason TEXT",
            ),
            (
                "reverses_key",
                "ALTER TABLE cash_movements ADD COLUMN reverses_key TEXT",
            ),
        ] {
            if !movement_columns.iter().any(|c| c == column) {
                pool.execute(ddl).await?;
            }
        }
    }
    // A repair or print job records the invoice that billed it and when it was handed back. The
    // columns are optional, so an old row has none until the one-time migrations fill them.
    for table in ["repairs", "print_jobs"] {
        let columns = table_columns(pool, table).await?;
        if columns.is_empty() {
            continue;
        }
        for column in [
            "billed_invoice_key",
            "billed_invoice_number",
            "delivered_at",
        ] {
            if !columns.iter().any(|c| c == column) {
                tracing::info!("Migrating '{table}' table: adding '{column}' column");
                pool.execute(format!("ALTER TABLE {table} ADD COLUMN {column} TEXT").as_str())
                    .await?;
            }
        }
    }
    migrate_drawer_state_to_users(pool).await?;
    migrate_drawer_state_sync_columns(pool).await?;
    // First-time setup used to store a key here that nothing ever read.
    pool.execute("DROP TABLE IF EXISTS api_keys").await?;

    Ok(())
}

/// Ensures `drawer_state` carries the sync metadata columns (`key`, `id`, `version`, `created_at`,
/// `updated_by_device`) and backfills existing rows before `idx_drawer_state_key_unique` runs.
async fn migrate_drawer_state_sync_columns(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let columns = table_columns(pool, "drawer_state").await?;
    if columns.is_empty() {
        return Ok(());
    }
    for (column, ddl) in [
        (
            "key",
            "ALTER TABLE drawer_state ADD COLUMN key TEXT NOT NULL DEFAULT ''",
        ),
        (
            "id",
            "ALTER TABLE drawer_state ADD COLUMN id TEXT NOT NULL DEFAULT ''",
        ),
        (
            "version",
            "ALTER TABLE drawer_state ADD COLUMN version INTEGER NOT NULL DEFAULT 1",
        ),
        (
            "created_at",
            "ALTER TABLE drawer_state ADD COLUMN created_at TEXT NOT NULL DEFAULT ''",
        ),
        (
            "updated_by_device",
            "ALTER TABLE drawer_state ADD COLUMN updated_by_device TEXT",
        ),
    ] {
        if !columns.iter().any(|c| c == column) {
            pool.execute(ddl).await?;
        }
    }
    pool.execute("UPDATE drawer_state SET key = user_key WHERE key = '' OR key IS NULL")
        .await?;
    pool.execute(
        "UPDATE drawer_state SET id = lower(hex(randomblob(12))) WHERE id = '' OR id IS NULL OR length(id) != 24",
    )
    .await?;
    pool.execute(
        "UPDATE drawer_state SET created_at = updated_at WHERE created_at = '' OR created_at IS NULL",
    )
    .await?;
    pool.execute(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_drawer_state_key_unique ON drawer_state(key)",
    )
    .await?;
    Ok(())
}

/// One-off rebuild of `drawer_state` from one row per machine to one row per user (the shift
/// owner). A row's owner is the cashier of its last shift, else of the latest shift on that
/// machine; when one user had several machines the most recently updated row wins, and a row
/// whose machine never had a shift is dropped. A no-op once the table has `user_key`.
async fn migrate_drawer_state_to_users(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let columns = table_columns(pool, "drawer_state").await?;
    if !columns.iter().any(|c| c == "terminal_id") {
        return Ok(());
    }
    tracing::info!("Migrating 'drawer_state' table: one balance per user instead of per machine");
    let mut tx = pool.begin().await?;
    tx.execute(
        r#"
        CREATE TABLE drawer_state_by_user (
            user_key TEXT PRIMARY KEY,
            current_balance_cents INTEGER NOT NULL DEFAULT 0,
            last_session_key TEXT,
            last_closing_float_cents INTEGER NOT NULL DEFAULT 0,
            updated_at TEXT NOT NULL
        );
        INSERT INTO drawer_state_by_user
            (user_key, current_balance_cents, last_session_key, last_closing_float_cents, updated_at)
        SELECT owner, current_balance_cents, last_session_key, last_closing_float_cents, updated_at
        FROM (
            SELECT owned.*,
                ROW_NUMBER() OVER (PARTITION BY owner ORDER BY updated_at DESC) AS newest
            FROM (
                SELECT d.current_balance_cents, d.last_session_key, d.last_closing_float_cents,
                    d.updated_at,
                    COALESCE(
                        (SELECT s.cashier_id FROM register_sessions s
                            WHERE s.key = d.last_session_key),
                        (SELECT s.cashier_id FROM register_sessions s
                            WHERE s.terminal_id = d.terminal_id
                            ORDER BY s.opened_at DESC LIMIT 1)
                    ) AS owner
                FROM drawer_state d
            ) owned
            WHERE owner IS NOT NULL
        )
        WHERE newest = 1;
        DROP TABLE drawer_state;
        ALTER TABLE drawer_state_by_user RENAME TO drawer_state;
        "#,
    )
    .await?;
    tx.commit().await
}

/// One-off rebuild of a desktop database whose `users` table still logs in by
/// `email`: the Admin becomes `admin`, every other login gets a username derived
/// from its email (see `derive_username`), `email` is dropped, and the audit
/// column `login_sessions.email_at_login` is renamed. There is no email fallback
/// afterwards. A no-op once the table has `username`.
async fn migrate_users_to_usernames(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    use sqlx::Row;

    let cols: Vec<(i32, String)> =
        sqlx::query_as("SELECT cid, name FROM pragma_table_info('users')")
            .fetch_all(pool)
            .await?;
    if cols.iter().any(|(_, n)| n == "username") || !cols.iter().any(|(_, n)| n == "email") {
        return Ok(());
    }
    tracing::info!("Migrating 'users' table: replacing 'email' with 'username'");

    let has_prefs = cols.iter().any(|(_, n)| n == "preferences_json");
    let rows = sqlx::query("SELECT key, email, role FROM users ORDER BY created_at, key")
        .fetch_all(pool)
        .await?;

    let mut taken = std::collections::HashSet::new();
    let mut assigned: Vec<(String, String)> = Vec::new();
    // The Admin first, so no other login can claim `admin`.
    for row in rows
        .iter()
        .filter(|r| r.get::<String, _>("role") == "admin")
    {
        taken.insert("admin".to_string());
        assigned.push((row.get("key"), "admin".to_string()));
    }
    for row in rows
        .iter()
        .filter(|r| r.get::<String, _>("role") != "admin")
    {
        let username = derive_username(&row.get::<String, _>("email"), &taken);
        taken.insert(username.clone());
        assigned.push((row.get("key"), username));
    }

    let mut tx = pool.begin().await?;
    sqlx::query("ALTER TABLE users ADD COLUMN username TEXT")
        .execute(&mut *tx)
        .await?;
    for (key, username) in &assigned {
        sqlx::query("UPDATE users SET username = $1 WHERE key = $2")
            .bind(username)
            .bind(key)
            .execute(&mut *tx)
            .await?;
    }
    // SQLite cannot drop a UNIQUE column, so rebuild the table around it.
    sqlx::query(
        r#"CREATE TABLE users_new (
            key TEXT PRIMARY KEY,
            id TEXT NOT NULL,
            name TEXT NOT NULL,
            username TEXT NOT NULL UNIQUE,
            password_hash TEXT NOT NULL,
            role TEXT NOT NULL,
            employee_key TEXT,
            preferences_json TEXT,
            is_active INTEGER NOT NULL DEFAULT 1,
            version INTEGER NOT NULL DEFAULT 1,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            deleted_at TEXT,
            updated_by_device TEXT
        )"#,
    )
    .execute(&mut *tx)
    .await?;
    let prefs = if has_prefs {
        "preferences_json"
    } else {
        "NULL"
    };
    sqlx::query(&format!(
        "INSERT INTO users_new (key, id, name, username, password_hash, role, employee_key, \
         preferences_json, is_active, version, created_at, updated_at, deleted_at, updated_by_device) \
         SELECT key, id, name, username, password_hash, role, employee_key, {prefs}, is_active, \
         version, created_at, updated_at, deleted_at, updated_by_device FROM users"
    ))
    .execute(&mut *tx)
    .await?;
    sqlx::query("DROP TABLE users").execute(&mut *tx).await?;
    sqlx::query("ALTER TABLE users_new RENAME TO users")
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok(())
}

/// Renames the login-session audit column `email_at_login` to `username_at_login`
/// and refreshes each row from its user when that user still exists.
async fn migrate_login_sessions_to_usernames(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let session_cols: Vec<(i32, String)> =
        sqlx::query_as("SELECT cid, name FROM pragma_table_info('login_sessions')")
            .fetch_all(pool)
            .await?;
    if !session_cols.iter().any(|(_, n)| n == "email_at_login") {
        return Ok(());
    }
    sqlx::query("ALTER TABLE login_sessions RENAME COLUMN email_at_login TO username_at_login")
        .execute(pool)
        .await?;
    let user_cols: Vec<(i32, String)> =
        sqlx::query_as("SELECT cid, name FROM pragma_table_info('users')")
            .fetch_all(pool)
            .await?;
    if user_cols.iter().any(|(_, n)| n == "username") {
        sqlx::query(
            "UPDATE login_sessions SET username_at_login = COALESCE( \
             (SELECT username FROM users WHERE users.key = login_sessions.user_key), \
             username_at_login)",
        )
        .execute(pool)
        .await?;
    }
    Ok(())
}
