-- SQLite schema for simplebash-pos backend
-- All tables maintain custom unique key, timestamps, version, and soft deletion.

CREATE TABLE IF NOT EXISTS products (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    sku TEXT NOT NULL UNIQUE,
    barcode TEXT,
    barcode_source TEXT,
    name TEXT NOT NULL,
    category_key TEXT NOT NULL,
    subcategory_key TEXT NOT NULL,
    stock_quantity INTEGER NOT NULL DEFAULT 0,
    -- The stock level at or below which the shop is told this product is running low; NULL
    -- means the product has no alert.
    min_stock_threshold INTEGER,
    is_serialized INTEGER NOT NULL DEFAULT 0,
    -- The warranty each unit comes with (`domain::warranties::ProductWarranty` as JSON).
    warranty TEXT NOT NULL,
    -- Work sold without counting stock (a photocopy); it has one price of its own.
    is_service INTEGER NOT NULL DEFAULT 0,
    service_price_cents INTEGER,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted_at TEXT,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_products_category_key ON products(category_key);
CREATE INDEX IF NOT EXISTS idx_products_subcategory_key ON products(subcategory_key);
CREATE INDEX IF NOT EXISTS idx_products_barcode ON products(barcode);
CREATE INDEX IF NOT EXISTS idx_products_sync ON products(updated_at, key);

CREATE TABLE IF NOT EXISTS categories (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    name TEXT NOT NULL UNIQUE,
    icon TEXT NOT NULL DEFAULT '',
    color TEXT NOT NULL DEFAULT '',
    -- The warranty a new product of this category starts with (`ProductWarranty` JSON).
    warranty_template TEXT,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted_at TEXT,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_categories_sync ON categories(updated_at, key);

CREATE TABLE IF NOT EXISTS subcategories (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    category_key TEXT NOT NULL,
    name TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted_at TEXT,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_subcategories_category_key ON subcategories(category_key);
CREATE INDEX IF NOT EXISTS idx_subcategories_sync ON subcategories(updated_at, key);

CREATE TABLE IF NOT EXISTS suppliers (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    name TEXT NOT NULL UNIQUE,
    contact_person TEXT NOT NULL,
    primary_phone TEXT NOT NULL,
    secondary_phone TEXT,
    contact_persons TEXT NOT NULL DEFAULT '[]',
    email TEXT,
    address TEXT NOT NULL,
    supplied_categories TEXT NOT NULL DEFAULT '[]',
    notes TEXT,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted_at TEXT,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_suppliers_sync ON suppliers(updated_at, key);

CREATE TABLE IF NOT EXISTS supplier_products (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    supplier_key TEXT NOT NULL,
    product_key TEXT NOT NULL,
    cost_price_cents INTEGER,
    notes TEXT,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted_at TEXT,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_sp_supplier_key ON supplier_products(supplier_key);
CREATE INDEX IF NOT EXISTS idx_sp_product_key ON supplier_products(product_key);
CREATE INDEX IF NOT EXISTS idx_sp_sync ON supplier_products(updated_at, key);

CREATE TABLE IF NOT EXISTS purchases (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    supplier_key TEXT NOT NULL,
    product_key TEXT NOT NULL,
    quantity INTEGER NOT NULL,
    line_total_cents INTEGER NOT NULL,
    charges_share_cents INTEGER NOT NULL,
    selling_price_cents INTEGER NOT NULL,
    date TEXT NOT NULL,
    receipt_key TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted_at TEXT,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_purchases_supplier_key ON purchases(supplier_key);
CREATE INDEX IF NOT EXISTS idx_purchases_product_key ON purchases(product_key);
CREATE INDEX IF NOT EXISTS idx_purchases_receipt_key ON purchases(receipt_key);
CREATE INDEX IF NOT EXISTS idx_purchases_sync ON purchases(updated_at, key);

-- One supplier invoice: the header of the purchase lines above (append-only).
CREATE TABLE IF NOT EXISTS purchase_receipts (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    receipt_number TEXT NOT NULL UNIQUE,
    supplier_key TEXT NOT NULL,
    reference_no TEXT,
    date TEXT NOT NULL,
    notes TEXT,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_receipts_supplier_reference ON purchase_receipts(supplier_key, reference_no);
CREATE INDEX IF NOT EXISTS idx_receipts_date ON purchase_receipts(date);
CREATE INDEX IF NOT EXISTS idx_receipts_sync ON purchase_receipts(updated_at, key);

-- Which payment paid how much of which receipt (append-only). A payment may settle several
-- receipts, and a receipt may be settled by several payments.
CREATE TABLE IF NOT EXISTS receipt_settlements (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    receipt_key TEXT NOT NULL,
    supplier_key TEXT NOT NULL,
    amount_cents INTEGER NOT NULL,
    payment_kind TEXT NOT NULL,
    payment_key TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_settlements_receipt_key ON receipt_settlements(receipt_key);
CREATE INDEX IF NOT EXISTS idx_settlements_payment_key ON receipt_settlements(payment_key);
CREATE INDEX IF NOT EXISTS idx_settlements_sync ON receipt_settlements(updated_at, key);

-- What a supplier took off the bill for short or damaged goods or a price difference (append-only;
-- a void is another row pointing at the one it cancels).
CREATE TABLE IF NOT EXISTS supplier_credits (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    supplier_key TEXT NOT NULL,
    receipt_key TEXT,
    amount_cents INTEGER NOT NULL,
    reason TEXT NOT NULL,
    note TEXT,
    reverses_key TEXT,
    recorded_by_user_id TEXT NOT NULL,
    recorded_by_name_snapshot TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_credits_supplier_key ON supplier_credits(supplier_key);
CREATE INDEX IF NOT EXISTS idx_credits_receipt_key ON supplier_credits(receipt_key);
CREATE INDEX IF NOT EXISTS idx_credits_sync ON supplier_credits(updated_at, key);

-- An extra charge on a receipt: shipping, duty, handling, insurance, other, or a supplier discount
-- (append-only). A third-party charge also names the payee and the payment that paid it.
CREATE TABLE IF NOT EXISTS receipt_charges (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    receipt_key TEXT NOT NULL,
    supplier_key TEXT NOT NULL,
    date TEXT NOT NULL,
    kind TEXT NOT NULL,
    amount_cents INTEGER NOT NULL,
    billed_by TEXT NOT NULL,
    allocation TEXT,
    payee_key TEXT,
    description TEXT,
    payment_kind TEXT,
    payment_key TEXT,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_charges_receipt_key ON receipt_charges(receipt_key);
CREATE INDEX IF NOT EXISTS idx_charges_supplier_key ON receipt_charges(supplier_key);
CREATE INDEX IF NOT EXISTS idx_charges_sync ON receipt_charges(updated_at, key);

CREATE TABLE IF NOT EXISTS stock_movements (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    product_id TEXT NOT NULL,
    batch_key TEXT,
    quantity_delta INTEGER NOT NULL,
    movement_type TEXT NOT NULL,
    reference_id TEXT,
    note TEXT,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted_at TEXT,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_stock_movements_product_id ON stock_movements(product_id);
CREATE INDEX IF NOT EXISTS idx_stock_movements_sync ON stock_movements(updated_at, key);

-- One delivery of a product: its own cost and selling price. `remaining_quantity`
-- is derived from the stock movements carrying the batch's key.
CREATE TABLE IF NOT EXISTS stock_batches (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    product_key TEXT NOT NULL,
    source TEXT NOT NULL,
    purchase_key TEXT,
    supplier_key TEXT,
    received_quantity INTEGER NOT NULL,
    remaining_quantity INTEGER NOT NULL DEFAULT 0,
    unit_cost_cents INTEGER NOT NULL,
    selling_price_cents INTEGER NOT NULL,
    received_at TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted_at TEXT,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_stock_batches_product_key ON stock_batches(product_key);
CREATE INDEX IF NOT EXISTS idx_stock_batches_sync ON stock_batches(updated_at, key);

CREATE TABLE IF NOT EXISTS customers (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    name TEXT NOT NULL,
    contact_person TEXT,
    primary_phone TEXT NOT NULL,
    secondary_phone TEXT,
    email TEXT,
    address TEXT,
    tags TEXT NOT NULL DEFAULT '[]',
    notes TEXT,
    outstanding_balance_cents INTEGER NOT NULL DEFAULT 0,
    total_purchases_cents INTEGER NOT NULL DEFAULT 0,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted_at TEXT,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_customers_primary_phone ON customers(primary_phone);
CREATE INDEX IF NOT EXISTS idx_customers_email ON customers(email);
CREATE INDEX IF NOT EXISTS idx_customers_sync ON customers(updated_at, key);

CREATE TABLE IF NOT EXISTS employees (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    name TEXT NOT NULL,
    phone TEXT NOT NULL,
    nic_or_id TEXT,
    role TEXT NOT NULL,
    default_split_type TEXT NOT NULL,
    default_split_value REAL NOT NULL DEFAULT 0,
    status TEXT NOT NULL,
    notes TEXT,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted_at TEXT,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_employees_sync ON employees(updated_at, key);

CREATE TABLE IF NOT EXISTS repairs (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    ticket_number TEXT NOT NULL UNIQUE,
    customer_key TEXT NOT NULL,
    customer_name TEXT NOT NULL,
    customer_phone TEXT NOT NULL,
    device_model TEXT NOT NULL,
    serial_number TEXT,
    issue_description TEXT NOT NULL,
    promised_ready_at TEXT,
    status TEXT NOT NULL,
    kind JSON NOT NULL,
    items JSON NOT NULL,
    price_cents INTEGER NOT NULL,
    cost_cents INTEGER NOT NULL,
    assigned_employee_id TEXT,
    assigned_employee_name TEXT,
    split_type TEXT,
    split_value REAL,
    billed_invoice_key TEXT,
    billed_invoice_number TEXT,
    delivered_at TEXT,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted_at TEXT,
    updated_by_device TEXT,
    one_line JSON
);

CREATE INDEX IF NOT EXISTS idx_repairs_customer_key ON repairs(customer_key);
CREATE INDEX IF NOT EXISTS idx_repairs_status ON repairs(status);
CREATE INDEX IF NOT EXISTS idx_repairs_sync ON repairs(updated_at, key);

CREATE TABLE IF NOT EXISTS print_jobs (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    ticket_number TEXT NOT NULL UNIQUE,
    customer_key TEXT NOT NULL,
    customer_name TEXT NOT NULL,
    customer_phone TEXT NOT NULL,
    job_type TEXT NOT NULL,
    quantity INTEGER NOT NULL DEFAULT 1,
    promised_ready_at TEXT,
    status TEXT NOT NULL,
    note TEXT,
    kind JSON NOT NULL,
    items JSON NOT NULL,
    frames JSON,
    price_cents INTEGER NOT NULL,
    cost_cents INTEGER NOT NULL,
    assigned_employee_id TEXT,
    assigned_employee_name TEXT,
    split_type TEXT,
    split_value REAL,
    billed_invoice_key TEXT,
    billed_invoice_number TEXT,
    delivered_at TEXT,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted_at TEXT,
    updated_by_device TEXT,
    one_line JSON
);

CREATE INDEX IF NOT EXISTS idx_print_jobs_customer_key ON print_jobs(customer_key);
CREATE INDEX IF NOT EXISTS idx_print_jobs_status ON print_jobs(status);
CREATE INDEX IF NOT EXISTS idx_print_jobs_sync ON print_jobs(updated_at, key);

CREATE TABLE IF NOT EXISTS invoices (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    invoice_number TEXT NOT NULL UNIQUE,
    customer_key TEXT,
    customer_name_snapshot TEXT,
    customer_phone_snapshot TEXT,
    customer_address_snapshot TEXT,
    cashier_id TEXT NOT NULL,
    cashier_name_snapshot TEXT NOT NULL,
    items JSON NOT NULL,
    subtotal_cents INTEGER NOT NULL,
    discount_type TEXT NOT NULL DEFAULT 'fixed',
    discount_value REAL NOT NULL DEFAULT 0.0,
    discount_cents INTEGER NOT NULL DEFAULT 0,
    total_cents INTEGER NOT NULL,
    advance_cents INTEGER NOT NULL DEFAULT 0,
    payment_method TEXT NOT NULL,
    split_payments JSON,
    is_credit INTEGER NOT NULL DEFAULT 0,
    amount_received_cents INTEGER,
    change_due_cents INTEGER,
    due_date TEXT,
    card_last4 TEXT,
    card_ref TEXT,
    online_ref TEXT,
    online_note TEXT,
    status TEXT NOT NULL,
    notes TEXT,
    shop_profile_snapshot JSON NOT NULL,
    warranty_terms_snapshot TEXT,
    document_selection TEXT,
    voided_at TEXT,
    voided_by TEXT,
    voided_reason TEXT,
    closed_at TEXT,
    closed_by TEXT,
    refunded_cents INTEGER NOT NULL DEFAULT 0,
    credit_note_count INTEGER NOT NULL DEFAULT 0,
    session_key TEXT,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted_at TEXT,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_invoices_customer_key ON invoices(customer_key);
CREATE INDEX IF NOT EXISTS idx_invoices_status ON invoices(status);
CREATE INDEX IF NOT EXISTS idx_invoices_created_at ON invoices(created_at);
CREATE INDEX IF NOT EXISTS idx_invoices_session_key ON invoices(session_key);
CREATE INDEX IF NOT EXISTS idx_invoices_sync ON invoices(updated_at, key);

CREATE TABLE IF NOT EXISTS payments (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    invoice_key TEXT NOT NULL,
    amount_cents INTEGER NOT NULL,
    payment_method TEXT NOT NULL,
    notes TEXT,
    session_key TEXT,
    recorded_by_user_id TEXT NOT NULL,
    recorded_by_name_snapshot TEXT NOT NULL,
    recorded_at TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted_at TEXT,
    updated_by_device TEXT,
    advance_key TEXT
);

CREATE INDEX IF NOT EXISTS idx_payments_invoice_key ON payments(invoice_key);
CREATE INDEX IF NOT EXISTS idx_payments_session_key ON payments(session_key);
CREATE INDEX IF NOT EXISTS idx_payments_created_at ON payments(created_at);
CREATE INDEX IF NOT EXISTS idx_payments_sync ON payments(updated_at, key);

CREATE TABLE IF NOT EXISTS credit_notes (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    credit_note_number TEXT NOT NULL UNIQUE,
    invoice_key TEXT,
    invoice_number TEXT,
    no_receipt INTEGER NOT NULL DEFAULT 0,
    customer_key TEXT,
    customer_name_snapshot TEXT,
    cashier_id TEXT NOT NULL,
    cashier_name_snapshot TEXT NOT NULL,
    returned_items JSON NOT NULL,
    exchange_items JSON NOT NULL DEFAULT '[]',
    exchange_reference TEXT,
    return_subtotal_cents INTEGER NOT NULL,
    exchange_subtotal_cents INTEGER NOT NULL,
    net_refund_cents INTEGER NOT NULL,
    refund_cash_cents INTEGER NOT NULL DEFAULT 0,
    balance_reduction_cents INTEGER NOT NULL DEFAULT 0,
    refund_breakdown JSON NOT NULL DEFAULT '[]',
    refund_payment_keys JSON NOT NULL DEFAULT '[]',
    status TEXT NOT NULL,
    is_manager_override INTEGER NOT NULL DEFAULT 0,
    override_approved_by TEXT,
    override_reason TEXT,
    notes TEXT,
    voided_at TEXT,
    voided_by TEXT,
    voided_reason TEXT,
    resolution JSON,
    session_key TEXT,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted_at TEXT,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_credit_notes_invoice_key ON credit_notes(invoice_key);
CREATE INDEX IF NOT EXISTS idx_credit_notes_session_key ON credit_notes(session_key);
CREATE INDEX IF NOT EXISTS idx_credit_notes_sync ON credit_notes(updated_at, key);

CREATE TABLE IF NOT EXISTS product_serials (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    product_key TEXT NOT NULL,
    serial_number TEXT NOT NULL UNIQUE,
    batch_key TEXT NOT NULL,
    status TEXT NOT NULL,
    invoice_key TEXT,
    sold_at TEXT,
    credit_note_key TEXT,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_ps_product_key_status ON product_serials(product_key, status);
CREATE INDEX IF NOT EXISTS idx_ps_sync ON product_serials(updated_at, key);

CREATE TABLE IF NOT EXISTS users (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    name TEXT NOT NULL,
    username TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL,
    pin_hash TEXT,
    role TEXT NOT NULL,
    employee_key TEXT,
    email TEXT,
    preferences_json TEXT,
    is_active INTEGER NOT NULL DEFAULT 1,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted_at TEXT,
    updated_by_device TEXT
);

CREATE TABLE IF NOT EXISTS login_sessions (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    user_key TEXT NOT NULL,
    name_at_login TEXT NOT NULL,
    username_at_login TEXT NOT NULL,
    role_at_login TEXT NOT NULL,
    ip_address TEXT,
    user_agent TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS password_reset_tokens (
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
CREATE INDEX IF NOT EXISTS idx_password_reset_tokens_user_key ON password_reset_tokens(user_key);

CREATE TABLE IF NOT EXISTS sku_counters (
    prefix TEXT PRIMARY KEY,
    seq INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS barcode_counters (
    prefix TEXT PRIMARY KEY,
    seq INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS sequence_counters (
    name TEXT PRIMARY KEY,
    prefix TEXT NOT NULL,
    padding INTEGER NOT NULL DEFAULT 6,
    next_val INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS sequence_blocks (
    key TEXT PRIMARY KEY,
    counter_name TEXT NOT NULL,
    device_id TEXT,
    start_seq INTEGER NOT NULL,
    end_seq INTEGER NOT NULL,
    current_seq INTEGER NOT NULL,
    reserved_at TEXT NOT NULL,
    expires_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS idempotency_keys (
    key TEXT NOT NULL,
    user_id TEXT NOT NULL,
    request_hash TEXT NOT NULL,
    status TEXT NOT NULL,
    response_status INTEGER,
    response_body TEXT,
    created_at TEXT NOT NULL,
    PRIMARY KEY (key, user_id)
);

CREATE TABLE IF NOT EXISTS import_batches (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    file_name TEXT NOT NULL,
    file_type TEXT NOT NULL,
    file_size_bytes INTEGER NOT NULL,
    target TEXT NOT NULL,
    status TEXT NOT NULL,
    total_rows INTEGER NOT NULL DEFAULT 0,
    processed_rows INTEGER NOT NULL DEFAULT 0,
    successful_rows INTEGER NOT NULL DEFAULT 0,
    failed_rows INTEGER NOT NULL DEFAULT 0,
    errors JSON,
    created_by_user_key TEXT,
    created_by_user_name TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

-- Customer quotations (priced offers; no stock/payment effect). Synced between
-- devices and the cloud (`Lifecycle` merge: the body is immutable, `status` only
-- moves active -> cancelled), hence version/deleted_at/updated_by_device and the
-- sync index below. `items` and `shop_profile_snapshot` are JSON text;
-- `valid_until` is YYYY-MM-DD so plain string comparison orders it correctly.
-- A database created before sync gets the three sync columns from
-- `clients::sqlite::migrate_schema`.
CREATE TABLE IF NOT EXISTS quotations (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    quotation_number TEXT NOT NULL UNIQUE,
    status TEXT NOT NULL,
    customer_key TEXT,
    customer_name TEXT NOT NULL,
    customer_phone TEXT,
    customer_address TEXT,
    items TEXT NOT NULL,
    subtotal_cents INTEGER NOT NULL,
    discount_type TEXT NOT NULL,
    discount_value REAL NOT NULL,
    discount_cents INTEGER NOT NULL,
    total_cents INTEGER NOT NULL,
    valid_until TEXT NOT NULL,
    notes TEXT,
    terms TEXT,
    prepared_by TEXT,
    shop_profile_snapshot TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted_at TEXT,
    updated_by_device TEXT,
    fulfilled_by_invoice_key TEXT,
    fulfilled_at TEXT,
    has_out_of_stock_items INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_quotations_created_at ON quotations(created_at);
CREATE INDEX IF NOT EXISTS idx_quotations_sync ON quotations(updated_at, key);
CREATE INDEX IF NOT EXISTS idx_quotations_id ON quotations(id);

CREATE TABLE IF NOT EXISTS generated_documents (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    entity_key TEXT NOT NULL,
    document_type TEXT NOT NULL,
    template_name TEXT NOT NULL,
    template_key TEXT NOT NULL,
    template_ref TEXT,
    template_title TEXT,
    template_version INTEGER,
    file_path TEXT NOT NULL,
    file_size_bytes INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_generated_documents_lookup ON generated_documents(entity_key, document_type, created_at DESC);

CREATE TABLE IF NOT EXISTS api_keys (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    hashed_key TEXT NOT NULL,
    name TEXT NOT NULL,
    role TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS system_installations (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    installation_id TEXT NOT NULL UNIQUE,
    app_version TEXT NOT NULL,
    platform TEXT NOT NULL,
    installed_at TEXT NOT NULL,
    setup_completed INTEGER NOT NULL DEFAULT 0,
    setup_completed_at TEXT,
    sample_data_loaded INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_system_installations_id ON system_installations(installation_id);


-- ---------------------------------------------------------------------------
-- Sync v2 (device side). Local-only bookkeeping: none of these tables is ever
-- synced, and backup export/import skips every `sync_*` table.
-- ---------------------------------------------------------------------------

CREATE TABLE IF NOT EXISTS sync_state (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    device_id TEXT NOT NULL,
    tenant_id TEXT,
    linked INTEGER NOT NULL DEFAULT 0,
    applying INTEGER NOT NULL DEFAULT 0,
    cloud_cursor INTEGER NOT NULL DEFAULT 0,
    last_pushed_outbox_seq INTEGER NOT NULL DEFAULT 0,
    clock_offset_ms INTEGER NOT NULL DEFAULT 0,
    capture_enabled INTEGER NOT NULL DEFAULT 0,
    bootstrap_active INTEGER NOT NULL DEFAULT 0,
    outbox_epoch TEXT,
    -- When the ledger rows were queued again for upload (`sync::migration`).
    ledger_requeued_at TEXT
);

CREATE TABLE IF NOT EXISTS sync_outbox (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    resource TEXT NOT NULL,
    key TEXT NOT NULL,
    op TEXT NOT NULL CHECK (op IN ('upsert', 'delete')),
    enqueued_at TEXT NOT NULL,
    UNIQUE (resource, key)
);

CREATE TABLE IF NOT EXISTS sync_row_meta (
    resource TEXT NOT NULL,
    key TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    device_id TEXT NOT NULL,
    version INTEGER NOT NULL,
    PRIMARY KEY (resource, key)
);

CREATE TABLE IF NOT EXISTS sync_conflicts (
    key TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    resource TEXT NOT NULL,
    entity_key TEXT NOT NULL,
    detail JSON NOT NULL,
    detected_at TEXT NOT NULL,
    resolved_at TEXT,
    resolution TEXT
);

CREATE INDEX IF NOT EXISTS idx_sync_conflicts_open ON sync_conflicts(resolved_at, detected_at);

CREATE TABLE IF NOT EXISTS sync_number_blocks (
    name TEXT NOT NULL,
    prefix TEXT NOT NULL,
    padding INTEGER NOT NULL,
    start_seq INTEGER NOT NULL,
    end_seq INTEGER NOT NULL,
    next_seq INTEGER NOT NULL,
    expires_at TEXT NOT NULL,
    PRIMARY KEY (name, start_seq)
);

CREATE TABLE IF NOT EXISTS document_template_settings (
    key TEXT PRIMARY KEY,
    selections TEXT NOT NULL DEFAULT '{}',
    options TEXT NOT NULL DEFAULT '{}',
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS label_templates (
    key TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    width_mm REAL NOT NULL,
    height_mm REAL NOT NULL,
    elements TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

-- Warranties (`modules::warranties`): one row per covered unit (a sold serial, or a whole
-- non-serialized invoice line). `coverage` is the JSON period copied at sale time; `ends_on` is
-- the last covered day (NULL: lifetime). Whether it has run out is worked out on read.
CREATE TABLE IF NOT EXISTS warranties (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    warranty_number TEXT NOT NULL,
    source_type TEXT NOT NULL,
    invoice_key TEXT NOT NULL,
    invoice_number TEXT NOT NULL,
    line_index INTEGER NOT NULL,
    product_key TEXT,
    repair_key TEXT,
    repair_item_key TEXT,
    print_job_key TEXT,
    print_job_item_key TEXT,
    item_name TEXT NOT NULL,
    serial_number TEXT,
    quantity INTEGER NOT NULL,
    claimed_quantity INTEGER NOT NULL DEFAULT 0,
    customer_key TEXT,
    customer_name TEXT,
    customer_phone TEXT,
    customer_phone_tail TEXT,
    coverage TEXT NOT NULL,
    warranty_type TEXT NOT NULL,
    terms TEXT,
    unit_price_cents INTEGER NOT NULL,
    starts_on TEXT NOT NULL,
    ends_on TEXT,
    status TEXT NOT NULL,
    void_reason TEXT,
    replaces_warranty_key TEXT,
    replaced_by_warranty_key TEXT,
    claim_count INTEGER NOT NULL,
    version INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_warranties_number ON warranties(warranty_number);
CREATE INDEX IF NOT EXISTS idx_warranties_serial ON warranties(serial_number);
CREATE INDEX IF NOT EXISTS idx_warranties_invoice_key ON warranties(invoice_key);
CREATE INDEX IF NOT EXISTS idx_warranties_invoice_number ON warranties(invoice_number);
CREATE INDEX IF NOT EXISTS idx_warranties_customer_key ON warranties(customer_key);
CREATE INDEX IF NOT EXISTS idx_warranties_phone_tail ON warranties(customer_phone_tail);
CREATE INDEX IF NOT EXISTS idx_warranties_repair_key ON warranties(repair_key);
CREATE INDEX IF NOT EXISTS idx_warranties_print_job_key ON warranties(print_job_key);
CREATE INDEX IF NOT EXISTS idx_warranties_sync ON warranties(updated_at, key);

-- A warranty's activity log: append-only, who did what and when.
CREATE TABLE IF NOT EXISTS warranty_events (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    warranty_key TEXT NOT NULL,
    claim_key TEXT,
    kind TEXT NOT NULL,
    from_status TEXT,
    to_status TEXT,
    note TEXT,
    actor_user_id TEXT NOT NULL,
    actor_name TEXT NOT NULL,
    approved_by_user_id TEXT,
    approved_by_name TEXT,
    version INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_warranty_events_warranty ON warranty_events(warranty_key, created_at);
CREATE INDEX IF NOT EXISTS idx_warranty_events_sync ON warranty_events(updated_at, key);

-- A warranty claim (RMA): a covered item brought back with a fault. `void_checks` and
-- `supplier` are JSON objects.
CREATE TABLE IF NOT EXISTS warranty_claims (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    claim_number TEXT NOT NULL,
    warranty_key TEXT NOT NULL,
    warranty_number TEXT NOT NULL,
    item_name TEXT NOT NULL,
    serial_number TEXT,
    quantity INTEGER NOT NULL DEFAULT 1,
    product_key TEXT,
    invoice_key TEXT NOT NULL,
    invoice_number TEXT NOT NULL,
    customer_key TEXT,
    customer_name TEXT,
    customer_phone TEXT,
    issue_description TEXT NOT NULL,
    void_checks TEXT NOT NULL,
    conditions TEXT NOT NULL DEFAULT '[]',
    assigned_employee_key TEXT,
    assigned_employee_name TEXT,
    status TEXT NOT NULL,
    inspection_notes TEXT,
    decision TEXT,
    decision_reason TEXT,
    decided_by_user_id TEXT,
    decided_by_name TEXT,
    expired_override_by_name TEXT,
    resolution_note TEXT,
    replacement_serial_number TEXT,
    replacement_warranty_key TEXT,
    credit_note_key TEXT,
    paid_repair_key TEXT,
    paid_repair_number TEXT,
    rework_repair_key TEXT,
    rework_repair_number TEXT,
    paid_print_job_key TEXT,
    paid_print_job_number TEXT,
    rework_print_job_key TEXT,
    rework_print_job_number TEXT,
    supplier TEXT,
    received_on TEXT NOT NULL,
    resolved_on TEXT,
    returned_on TEXT,
    version INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_warranty_claims_status ON warranty_claims(status, created_at);
CREATE INDEX IF NOT EXISTS idx_warranty_claims_warranty ON warranty_claims(warranty_key);
CREATE INDEX IF NOT EXISTS idx_warranty_claims_invoice ON warranty_claims(invoice_key);
CREATE INDEX IF NOT EXISTS idx_warranty_claims_sync ON warranty_claims(updated_at, key);

-- Shop warranty condition checklist templates (`modules::warranties`): condition tags maintained
-- per shop for intake checks. The key is derived from the normalized name.
CREATE TABLE IF NOT EXISTS warranty_condition_templates (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    name TEXT NOT NULL,
    active INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1
);

CREATE INDEX IF NOT EXISTS idx_warranty_condition_templates_name ON warranty_condition_templates(name COLLATE NOCASE);

-- Ready-made repair services (`modules::repairs`): the key is derived from the name, so the
-- same service added on two tills is one row. Never deleted; hidden with `active = 0`.
CREATE TABLE IF NOT EXISTS repair_service_templates (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    name TEXT NOT NULL,
    labor_cents INTEGER NOT NULL,
    labor_cost_cents INTEGER,
    warranty JSON NOT NULL,
    active INTEGER NOT NULL,
    version INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_repair_service_templates_sync ON repair_service_templates(updated_at, key);

-- Ready-made print services (`modules::print_jobs`): the key is derived from the name, so the
-- same service added on two tills is one row. Never deleted; hidden with `active = 0`.
CREATE TABLE IF NOT EXISTS print_service_templates (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    name TEXT NOT NULL,
    unit_price_cents INTEGER NOT NULL,
    unit_cost_cents INTEGER,
    warranty JSON NOT NULL,
    active INTEGER NOT NULL,
    version INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_print_service_templates_sync ON print_service_templates(updated_at, key);

-- The frame size list (`modules::print_jobs`): one row per size and width, with a key derived
-- from both, so the same frame added on two tills is one row. Never deleted; hidden with
-- `active = 0`.
CREATE TABLE IF NOT EXISTS print_frame_sizes (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    size TEXT NOT NULL,
    width_hundredths_inch INTEGER NOT NULL,
    active INTEGER NOT NULL,
    version INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_print_frame_sizes_sync ON print_frame_sizes(updated_at, key);

-- Bundles (`modules::bundles`): a shop-wide saved list of products and quantities, no prices.
-- `items` is a JSON array of `{productKey, quantity}`. Deleted with `deleted_at`, never removed.
CREATE TABLE IF NOT EXISTS bundles (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    name TEXT NOT NULL,
    items JSON NOT NULL,
    version INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted_at TEXT,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_bundles_sync ON bundles(updated_at, key);

-- Customer advances (`modules::advances`): money a customer pays before a bill exists. Append-only;
-- what is left of one is worked out on read from the payments applied to bills and the
-- settlements below. The job tag is three columns, all set or all NULL.
CREATE TABLE IF NOT EXISTS advances (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    advance_number TEXT NOT NULL,
    customer_key TEXT NOT NULL,
    customer_name_snapshot TEXT NOT NULL,
    job_kind TEXT,
    job_key TEXT,
    job_ticket_number TEXT,
    amount_cents INTEGER NOT NULL,
    payment_method TEXT NOT NULL,
    card_last4 TEXT,
    reference TEXT,
    note TEXT,
    session_key TEXT,
    received_by_user_id TEXT NOT NULL,
    received_by_name_snapshot TEXT NOT NULL,
    received_at TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_advances_customer_key ON advances(customer_key);
CREATE INDEX IF NOT EXISTS idx_advances_job_key ON advances(job_key);
CREATE INDEX IF NOT EXISTS idx_advances_session_key ON advances(session_key);
CREATE INDEX IF NOT EXISTS idx_advances_received_at ON advances(received_at);
CREATE INDEX IF NOT EXISTS idx_advances_sync ON advances(updated_at, key);

-- A refund, forfeit or reversal of an advance (append-only). A reversal's key is
-- `<advance key>_rev`, so two devices reversing the same advance write one row.
CREATE TABLE IF NOT EXISTS advance_settlements (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    advance_key TEXT NOT NULL,
    kind TEXT NOT NULL,
    amount_cents INTEGER NOT NULL,
    payment_method TEXT,
    reference TEXT,
    reason TEXT NOT NULL,
    session_key TEXT,
    recorded_by_user_id TEXT NOT NULL,
    recorded_by_name_snapshot TEXT NOT NULL,
    approved_by_user_id TEXT,
    approved_by_name_snapshot TEXT,
    recorded_at TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_advance_settlements_advance_key ON advance_settlements(advance_key);
CREATE INDEX IF NOT EXISTS idx_advance_settlements_session_key ON advance_settlements(session_key);
CREATE INDEX IF NOT EXISTS idx_advance_settlements_recorded_at ON advance_settlements(recorded_at);
CREATE INDEX IF NOT EXISTS idx_advance_settlements_sync ON advance_settlements(updated_at, key);

-- Shop notifications (`modules::notifications`): written once, removed after the retention
-- window. The audience is `audience_type` ('everyone' | 'permission' | 'user') with the
-- permission or user key in `audience_value`; a link is `link_path` + `link_label` or neither.
CREATE TABLE IF NOT EXISTS notifications (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    category TEXT NOT NULL,
    severity TEXT NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    link_path TEXT,
    link_label TEXT,
    audience_type TEXT NOT NULL,
    audience_value TEXT,
    source TEXT NOT NULL,
    dedupe_key TEXT,
    raised_by_user_key TEXT,
    version INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_notifications_created ON notifications(created_at, key);
CREATE INDEX IF NOT EXISTS idx_notifications_sync ON notifications(updated_at, key);

-- Per-user read marks of notifications; `created_at` is when it was read.
CREATE TABLE IF NOT EXISTS notification_reads (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    notification_key TEXT NOT NULL,
    user_key TEXT NOT NULL,
    version INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_device TEXT
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_notification_reads_user ON notification_reads(notification_key, user_key);
CREATE INDEX IF NOT EXISTS idx_notification_reads_sync ON notification_reads(updated_at, key);

-- Label print history (`modules::labels`): one row per print or download,
-- `items` is a JSON array of the sticker groups as printed. Not synced.
CREATE TABLE IF NOT EXISTS label_print_jobs (
    key TEXT PRIMARY KEY,
    template_key TEXT NOT NULL,
    template_name TEXT NOT NULL,
    width_mm REAL NOT NULL,
    height_mm REAL NOT NULL,
    action TEXT NOT NULL,
    method TEXT,
    printer_name TEXT,
    dpi INTEGER,
    outcome TEXT NOT NULL,
    error TEXT,
    printed_by_user_id TEXT NOT NULL,
    printed_by_name TEXT NOT NULL,
    items TEXT NOT NULL,
    total_labels INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_label_print_jobs_created_at ON label_print_jobs (created_at);

CREATE TABLE IF NOT EXISTS shop_profiles (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    legal_name TEXT NOT NULL DEFAULT '',
    trading_name TEXT NOT NULL DEFAULT '',
    address_lines TEXT NOT NULL DEFAULT '[]',
    primary_phone TEXT NOT NULL DEFAULT '',
    secondary_phone TEXT NOT NULL DEFAULT '',
    email TEXT NOT NULL DEFAULT '',
    website TEXT NOT NULL DEFAULT '',
    business_reg_no TEXT NOT NULL DEFAULT '',
    logo_base64 TEXT NOT NULL DEFAULT '',
    bank_name TEXT NOT NULL DEFAULT '',
    bank_branch TEXT NOT NULL DEFAULT '',
    account_name TEXT NOT NULL DEFAULT '',
    account_number TEXT NOT NULL DEFAULT '',
    default_warranty_text TEXT NOT NULL DEFAULT '',
    default_footer_text TEXT NOT NULL DEFAULT '',
    receipt_footer_text TEXT NOT NULL DEFAULT '',
    job_receipt_terms_text TEXT NOT NULL DEFAULT '',
    uncollected_after_days INTEGER,
    daily_sales_goal_cents INTEGER,
    allow_shared_user_sessions INTEGER NOT NULL DEFAULT 0,
    allow_staff_multi_device_sessions INTEGER NOT NULL DEFAULT 0,
    print_outstanding_bills INTEGER NOT NULL DEFAULT 0,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted_at TEXT,
    updated_by_device TEXT
);

CREATE TABLE IF NOT EXISTS register_sessions (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    session_number TEXT NOT NULL UNIQUE,
    terminal_id TEXT NOT NULL,
    cashier_id TEXT NOT NULL,
    cashier_name_snapshot TEXT NOT NULL,
    status TEXT NOT NULL,
    opened_at TEXT NOT NULL,
    opening_float_cents INTEGER NOT NULL,
    opening_denominations JSON,
    opening_note TEXT,
    expected_opening_float_cents INTEGER,
    opening_discrepancy_cents INTEGER NOT NULL DEFAULT 0,
    opening_discrepancy_reason TEXT,
    opening_approved_by_id TEXT,
    opening_approved_by_name TEXT,
    closed_at TEXT,
    closing_cashier_id TEXT,
    closing_cashier_name_snapshot TEXT,
    expected_cash_cents INTEGER,
    counted_cash_cents INTEGER,
    cash_variance_cents INTEGER,
    closing_denominations JSON,
    closing_note TEXT,
    closing_float_cents INTEGER,
    cash_drop_to_safe_cents INTEGER,
    variance_reason TEXT,
    variance_approved_by_id TEXT,
    variance_approved_by_name TEXT,
    reopened_at TEXT,
    reopened_by_id TEXT,
    reopened_by_name TEXT,
    reopened_reason TEXT,
    total_cash_sales_cents INTEGER NOT NULL DEFAULT 0,
    total_card_sales_cents INTEGER NOT NULL DEFAULT 0,
    total_online_sales_cents INTEGER NOT NULL DEFAULT 0,
    total_credit_sales_cents INTEGER NOT NULL DEFAULT 0,
    total_cash_refunds_cents INTEGER NOT NULL DEFAULT 0,
    total_cash_advances_cents INTEGER NOT NULL DEFAULT 0,
    total_cash_advance_refunds_cents INTEGER NOT NULL DEFAULT 0,
    total_pay_in_cents INTEGER NOT NULL DEFAULT 0,
    total_pay_out_cents INTEGER NOT NULL DEFAULT 0,
    total_owner_withdrawals_cents INTEGER NOT NULL DEFAULT 0,
    total_cash_drops_cents INTEGER NOT NULL DEFAULT 0,
    has_late_movements INTEGER NOT NULL DEFAULT 0,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted_at TEXT,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_register_sessions_terminal_status ON register_sessions(terminal_id, status);
CREATE INDEX IF NOT EXISTS idx_register_sessions_cashier_id ON register_sessions(cashier_id);
CREATE INDEX IF NOT EXISTS idx_register_sessions_status ON register_sessions(status);
CREATE INDEX IF NOT EXISTS idx_register_sessions_created_at ON register_sessions(created_at);
CREATE INDEX IF NOT EXISTS idx_register_sessions_sync ON register_sessions(updated_at, key);

CREATE TABLE IF NOT EXISTS cash_movements (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    movement_number TEXT NOT NULL UNIQUE,
    movement_type TEXT NOT NULL,
    direction TEXT NOT NULL,
    amount_cents INTEGER NOT NULL,
    session_key TEXT,
    terminal_id TEXT NOT NULL,
    category_key TEXT NOT NULL,
    custom_label TEXT,
    payee_key TEXT,
    payee_name TEXT,
    period_start TEXT,
    period_end TEXT,
    reference_no TEXT,
    note TEXT,
    recorded_by_user_id TEXT NOT NULL,
    recorded_by_name_snapshot TEXT NOT NULL,
    approved_by_user_id TEXT,
    approved_by_name_snapshot TEXT,
    approval_reason TEXT,
    reverses_key TEXT,
    recorded_late INTEGER NOT NULL DEFAULT 0,
    original_variance_session_key TEXT,
    receipt_key TEXT,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted_at TEXT,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_cash_movements_session_key ON cash_movements(session_key);
CREATE INDEX IF NOT EXISTS idx_cash_movements_terminal_id ON cash_movements(terminal_id);
CREATE INDEX IF NOT EXISTS idx_cash_movements_movement_type ON cash_movements(movement_type);
CREATE INDEX IF NOT EXISTS idx_cash_movements_created_at ON cash_movements(created_at);
CREATE INDEX IF NOT EXISTS idx_cash_movements_sync ON cash_movements(updated_at, key);
CREATE INDEX IF NOT EXISTS idx_cash_movements_category_key ON cash_movements(category_key);
CREATE INDEX IF NOT EXISTS idx_cash_movements_payee_key ON cash_movements(payee_key);
CREATE INDEX IF NOT EXISTS idx_cash_movements_reverses_key ON cash_movements(reverses_key);

-- Categories a drawer movement is filed under. Hidden or merged categories stay
-- (history points at them); `merged_into_key` redirects readers so movements stay append-only.
-- No UNIQUE on (movement_type, normalized_name): the key is derived from them, so the
-- same name made on two devices is the same row; the service refuses a name already in use.
CREATE TABLE IF NOT EXISTS cash_categories (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    movement_type TEXT NOT NULL,
    name TEXT NOT NULL,
    name_si TEXT,
    normalized_name TEXT NOT NULL,
    report_group TEXT NOT NULL,
    is_system INTEGER NOT NULL,
    review_status TEXT NOT NULL,
    pinned INTEGER NOT NULL,
    sort_order INTEGER NOT NULL,
    active INTEGER NOT NULL,
    requires_receipt INTEGER NOT NULL,
    requires_approval_over_cents INTEGER,
    merged_into_key TEXT,
    created_by_name_snapshot TEXT,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_cash_categories_type ON cash_categories(movement_type, normalized_name);
CREATE INDEX IF NOT EXISTS idx_cash_categories_sync ON cash_categories(updated_at, key);

-- The expense ledger: costs paid from the bank, a card or online, or bills still to pay. A
-- cost paid from the drawer is a cash movement and is read from there, never copied here.
-- How much is paid and the status are worked out from the payments at read time. Both tables
-- are edited in place (`version`) and deleted softly (`deleted_at`, who and why are kept).
CREATE TABLE IF NOT EXISTS expenses (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    expense_number TEXT NOT NULL UNIQUE,
    expense_date TEXT NOT NULL,
    category_key TEXT NOT NULL,
    payee_key TEXT,
    payee_name TEXT,
    amount_cents INTEGER NOT NULL,
    due_date TEXT,
    reference_no TEXT,
    note TEXT,
    recorded_by_user_id TEXT NOT NULL,
    recorded_by_name_snapshot TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_device TEXT,
    item_description TEXT,
    deleted_at TEXT,
    deleted_by_name_snapshot TEXT,
    delete_reason TEXT
);

CREATE INDEX IF NOT EXISTS idx_expenses_date ON expenses(expense_date);
CREATE INDEX IF NOT EXISTS idx_expenses_category_key ON expenses(category_key);
CREATE INDEX IF NOT EXISTS idx_expenses_sync ON expenses(updated_at, key);

CREATE TABLE IF NOT EXISTS expense_payments (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    expense_key TEXT NOT NULL,
    amount_cents INTEGER NOT NULL,
    paid_from TEXT NOT NULL,
    paid_on TEXT NOT NULL,
    reference_no TEXT,
    note TEXT,
    recorded_by_user_id TEXT NOT NULL,
    recorded_by_name_snapshot TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_device TEXT,
    deleted_at TEXT,
    deleted_by_name_snapshot TEXT,
    delete_reason TEXT
);

CREATE INDEX IF NOT EXISTS idx_expense_payments_expense_key ON expense_payments(expense_key);
CREATE INDEX IF NOT EXISTS idx_expense_payments_sync ON expense_payments(updated_at, key);

-- Money received that is not a sale (cash outside the drawer, bank, card or online). Cash into
-- the drawer is a cash movement.
CREATE TABLE IF NOT EXISTS incomes (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    income_number TEXT NOT NULL UNIQUE,
    income_date TEXT NOT NULL,
    category_key TEXT NOT NULL,
    payee_key TEXT,
    payee_name TEXT,
    amount_cents INTEGER NOT NULL,
    received_into TEXT NOT NULL,
    item_description TEXT,
    reference_no TEXT,
    note TEXT,
    recorded_by_user_id TEXT NOT NULL,
    recorded_by_name_snapshot TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_incomes_date ON incomes(income_date);
CREATE INDEX IF NOT EXISTS idx_incomes_category_key ON incomes(category_key);
CREATE INDEX IF NOT EXISTS idx_incomes_sync ON incomes(updated_at, key);

-- Where the bank, card and online accounts start: one row per kind (`aopen_bank`...), set once by the
-- owner. Balances are worked out from activity on and after `as_of_date`, never stored.
CREATE TABLE IF NOT EXISTS account_openings (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    kind TEXT NOT NULL,
    opening_balance_cents INTEGER NOT NULL,
    as_of_date TEXT NOT NULL,
    set_by_name_snapshot TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_account_openings_sync ON account_openings(updated_at, key);

-- The shop's drawer rules: one row (`cset_shop`). Seeded with the shipped starting values and then
-- edited by the owner; nothing reads a value that is not here.
CREATE TABLE IF NOT EXISTS cash_settings (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    undo_window_seconds INTEGER NOT NULL,
    approval_threshold_cents INTEGER,
    quick_amounts_cents JSON NOT NULL,
    float_target_cents INTEGER,
    updated_by_name_snapshot TEXT,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_cash_settings_sync ON cash_settings(updated_at, key);

-- Receipt photos attached to a cash movement, expense or income. The image is kept as base64 text
-- (small: the app shrinks it first) so it syncs like any other row. Append-only.
CREATE TABLE IF NOT EXISTS attachments (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    owner_kind TEXT NOT NULL,
    owner_key TEXT NOT NULL,
    file_name TEXT NOT NULL,
    content_type TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    data_base64 TEXT NOT NULL,
    uploaded_by_user_id TEXT NOT NULL,
    uploaded_by_name_snapshot TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_attachments_owner ON attachments(owner_kind, owner_key);
CREATE INDEX IF NOT EXISTS idx_attachments_sync ON attachments(updated_at, key);

-- Where a supplier balance starts (what the shop owed on a day) and, for staff, any advance owed before
-- the records began. One row per supplier or employee (`bopen_<key>`); balances are never stored.
CREATE TABLE IF NOT EXISTS balance_openings (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    subject_kind TEXT NOT NULL,
    subject_key TEXT NOT NULL,
    opening_balance_cents INTEGER NOT NULL,
    as_of_date TEXT NOT NULL,
    set_by_name_snapshot TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_balance_openings_sync ON balance_openings(updated_at, key);

-- Part of a staff advance taken back from the staff member's pay. Append-only.
CREATE TABLE IF NOT EXISTS advance_recoveries (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    employee_key TEXT NOT NULL,
    amount_cents INTEGER NOT NULL,
    recovered_on TEXT NOT NULL,
    note TEXT,
    recorded_by_user_id TEXT NOT NULL,
    recorded_by_name_snapshot TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_advance_recoveries_employee_key ON advance_recoveries(employee_key);
CREATE INDEX IF NOT EXISTS idx_advance_recoveries_sync ON advance_recoveries(updated_at, key);

-- Regular bills (rent, electricity, subscriptions). The key is derived from the category and payee,
-- so the same bill made on two devices is one row. Never deleted: `active = 0` stops reminders.
CREATE TABLE IF NOT EXISTS recurring_expenses (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    category_key TEXT NOT NULL,
    payee_key TEXT,
    amount_cents INTEGER NOT NULL,
    due_day INTEGER NOT NULL,
    remind_days_before INTEGER NOT NULL,
    paid_from TEXT NOT NULL,
    note TEXT,
    active INTEGER NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_device TEXT,
    item_description TEXT
);

CREATE INDEX IF NOT EXISTS idx_recurring_expenses_sync ON recurring_expenses(updated_at, key);

-- Vendors (landlords, utility companies) and free-typed payees. Suppliers and staff
-- are not copied here; the payee directory lists them straight from their own tables.
CREATE TABLE IF NOT EXISTS payees (
    key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    payee_type TEXT NOT NULL,
    name TEXT NOT NULL,
    normalized_name TEXT NOT NULL,
    phone TEXT,
    active INTEGER NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_device TEXT
);

CREATE INDEX IF NOT EXISTS idx_payees_name ON payees(payee_type, normalized_name);
CREATE INDEX IF NOT EXISTS idx_payees_sync ON payees(updated_at, key);

CREATE TABLE IF NOT EXISTS drawer_state (
    key TEXT NOT NULL DEFAULT '',
    id TEXT NOT NULL DEFAULT '',
    user_key TEXT PRIMARY KEY,
    current_balance_cents INTEGER NOT NULL DEFAULT 0,
    last_session_key TEXT,
    last_closing_float_cents INTEGER NOT NULL DEFAULT 0,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL DEFAULT '',
    updated_at TEXT NOT NULL,
    updated_by_device TEXT
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_drawer_state_key_unique ON drawer_state(key);

-- Registered mobile push tokens per user and device.
CREATE TABLE IF NOT EXISTS notification_devices (
    key TEXT PRIMARY KEY,
    user_key TEXT NOT NULL,
    device_id TEXT NOT NULL,
    token TEXT NOT NULL,
    platform TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_notification_devices_user_device
    ON notification_devices(user_key, device_id);

-- Per-user notification preferences, quiet hours, and channel flags.
CREATE TABLE IF NOT EXISTS notification_settings (
    key TEXT PRIMARY KEY,
    user_key TEXT NOT NULL,
    push_enabled INTEGER NOT NULL,
    quiet_hours_enabled INTEGER NOT NULL,
    quiet_hours_start TEXT NOT NULL,
    quiet_hours_end TEXT NOT NULL,
    time_sensitive_enabled INTEGER NOT NULL,
    badge_sync_enabled INTEGER NOT NULL,
    geofence_enabled INTEGER NOT NULL,
    enabled_settings TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_notification_settings_user
    ON notification_settings(user_key);

-- Recorded interactive notification actions (approve, reject, snooze, mark_read, reply).
CREATE TABLE IF NOT EXISTS notification_actions (
    key TEXT PRIMARY KEY,
    notification_key TEXT NOT NULL,
    user_key TEXT NOT NULL,
    action TEXT NOT NULL,
    reply_text TEXT,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_notification_actions_notif
    ON notification_actions(notification_key, created_at);




