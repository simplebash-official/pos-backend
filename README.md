<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/readme/hero-dark.svg">
  <img alt="pos-backend: the REST API behind SimpleBash POS" src="docs/readme/hero-light.svg" width="100%">
</picture>

<h1>SimpleBash POS API: open-source point-of-sale backend in Rust</h1>

[![CI](https://github.com/simplebash-official/pos-backend/actions/workflows/ci.yml/badge.svg)](https://github.com/simplebash-official/pos-backend/actions/workflows/ci.yml)
[![License: AGPL v3](https://img.shields.io/badge/License-AGPL_v3-blue.svg)](LICENSE)
![Rust 2024](https://img.shields.io/badge/Rust-2024_edition-dea584?logo=rust&logoColor=white)
![Axum](https://img.shields.io/badge/Axum-0.8-7c3aed)
![SQLite](https://img.shields.io/badge/SQLite-desktop-0f80cc?logo=sqlite&logoColor=white)
![MongoDB](https://img.shields.io/badge/MongoDB-server-13aa52?logo=mongodb&logoColor=white)

**[How it works](#-how-it-works)** ·
**[Run it](#-run-it-locally)** ·
**[Configuration](#%EF%B8%8F-configuration)** ·
**[API](#-api-overview)** ·
**[Development](#-development)** ·
**[Deployment](#-deployment)**

</div>

<br>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/readme/backend-showcase-dark.png">
  <img alt="The API's Swagger reference next to the SimpleBash POS app it serves" src="docs/readme/backend-showcase-light.png" width="100%">
</picture>

The REST API behind **SimpleBash POS**, a point-of-sale system for repair and
retail shops: billing, repairs, print jobs, inventory, customers, suppliers,
staff and reports. Written in Rust with [Axum](https://github.com/tokio-rs/axum).

It is free and open source (AGPL-3.0), made in Sri Lanka, and powers the
hosted SimpleBash POS at [pos.simplebash.com](https://pos.simplebash.com) as well as the offline
[desktop app](https://github.com/simplebash-official/pos-desktop).

The same binary runs in two very different places:

- **Desktop**: bundled inside the [desktop app](https://github.com/simplebash-official/pos-desktop),
  one shop, **SQLite**, listening only on `127.0.0.1`, fully offline.
- **Web / server**: behind nginx with **MongoDB**, either one shop or many
  shops on one server (`TENANT_MODE=multi`, each shop's data isolated).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/readme/stats-dark.svg">
  <img alt="340+ API operations, 40+ modules, 1,200+ Rust tests, 2 databases, 1 binary with two homes" src="docs/readme/stats-light.svg" width="100%">
</picture>

## 🧩 The SimpleBash POS family

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/readme/family-dark.svg">
  <img alt="The four SimpleBash POS repositories, with pos-backend highlighted" src="docs/readme/family-light.svg" width="100%">
</picture>

| Repository | What it is |
| --- | --- |
| **pos-backend** (this repo) | REST API: Rust / Axum, SQLite or MongoDB |
| [pos-frontend](https://github.com/simplebash-official/pos-frontend) | The cashier & back-office UI: React / Vite / Mantine |
| [document-server](https://github.com/simplebash-official/document-server) | Renders invoices, receipts, reports and labels to PDF: Rust / Typst |
| [pos-desktop](https://github.com/simplebash-official/pos-desktop) | Windows / macOS / Linux app (Tauri) that bundles all three |

## ✨ What's inside

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/readme/features-dark.svg">
  <img alt="Feature overview: billing, repairs and print jobs, inventory, access control, SQLite or MongoDB, multi-tenant, offline sync, safe by default, API docs" src="docs/readme/features-light.svg" width="100%">
</picture>

<details>
<summary><b>The full list, in words</b></summary>

- **Billing**: sales with split payments (cash, card, online, credit), discounts,
  credit sales with instalments, voids, and **credit notes** for returns. Totals
  are always computed on the server, never trusted from the client.
- **Repairs & print jobs**: job tickets with status tracking, assigned staff and
  commission splits, billed straight into a sale.
- **Inventory**: products with auto-generated SKUs and EAN-13 barcodes, stock
  movements with full history, serial numbers, low-stock alerts, categories and
  subcategories, and spreadsheet import.
- **Customers, suppliers & purchases**: customer accounts and balances,
  supplier catalogues, and purchase receipts that update stock.
- **Money**: cash shifts and drawer movements, expenses, income, dues,
  cash and bank balances, profit and loss.
- **Staff & access control**: Admin / Manager / Staff roles with fixed
  permission sets, Argon2id password hashing, JWT sessions, login audit log,
  failed-login throttling, and instant revocation when an account is
  deactivated.
- **Reports & analytics**: dashboard KPIs, daily sales, monthly profit, top
  products, inventory valuation, employee commissions, outstanding balances,
  and a cached analytics engine for charts.
- **Documents**: A4 invoices, thermal receipts, credit notes, job slips,
  warranty cards and labels, rendered as PDFs by
  [document-server](https://github.com/simplebash-official/document-server).
- **Desktop extras**: database backup / restore, first-run setup wizard API,
  and device sync to the cloud.
- **API docs built in**: OpenAPI 3 spec and Swagger UI at `/docs`.

</details>

## 🧠 How it works

### Where the backend sits

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/readme/diagrams/system-map-dark.png">
  <img alt="System map: browsers and the desktop app call pos-backend, which stores data in SQLite or MongoDB and asks document-server for PDFs" src="docs/readme/diagrams/system-map-light.png" width="100%">
</picture>

### One binary, two homes

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/readme/diagrams/deployment-modes-dark.png">
  <img alt="Deployment modes: desktop single shop with SQLite on loopback, or a server behind nginx with MongoDB, single or multi-tenant" src="docs/readme/diagrams/deployment-modes-light.png" width="100%">
</picture>

### The life of a request

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/readme/diagrams/request-lifecycle-dark.png">
  <img alt="Request lifecycle through the middleware stack, extractors, service and repository to SQLite or MongoDB, then the response envelope" src="docs/readme/diagrams/request-lifecycle-light.png" width="100%">
</picture>

Every request passes the same layers, outermost first: request logging (with
an `X-Request-Id`), tenant context, timing headers, **idempotency** (a repeated
`Idempotency-Key` gets the stored answer back instead of a second write),
notifications, sync bookkeeping, tracing, CORS and **rate limiting**. Then the
handler's extractors (`CurrentUser`, `AdminUser`) check the token and the
permission, the module's service runs the business rules, and its repository
talks to the database through one `Db` handle: every repository function has a
SQLite branch and a MongoDB branch.

### Ringing up a sale

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/readme/diagrams/sale-flow-dark.png">
  <img alt="Sale flow: the app sends the cart, the backend recomputes every total with pos-calc-core, saves it, and asks document-server for the receipt" src="docs/readme/diagrams/sale-flow-light.png" width="100%">
</picture>

The money maths lives in one Rust crate, **`crates/pos-calc-core`**. The server
uses it to price every sale before it is saved, and `crates/pos-calc-wasm`
compiles the same code to WebAssembly for the
[frontend](https://github.com/simplebash-official/pos-frontend), so the screen
and the receipt always agree.

> [!TIP]
> Every diagram here is a real [Excalidraw](https://excalidraw.com) drawing. Open
> any `.excalidraw` file in [`docs/readme/diagrams/`](docs/readme/diagrams) at
> excalidraw.com to edit it.

## 🧰 Tech stack

Rust (edition 2024) · Axum 0.8 · Tokio · SQLite (sqlx) · MongoDB driver 3 ·
utoipa (OpenAPI + Swagger UI) · jsonwebtoken · argon2 · tower-http ·
wasm-bindgen (for `pos-calc-wasm`).

## 🚀 Run it locally

### Prerequisites

- [Rust](https://rustup.rs) stable (1.85 or newer; CI and Docker use the latest stable)
- A running [document-server](https://github.com/simplebash-official/document-server)
  for invoice/receipt PDFs (everything else works without it)
- MongoDB: only if you use `DATABASE_TYPE=mongodb`. SQLite needs nothing.

### With SQLite

```bash
git clone https://github.com/simplebash-official/pos-backend.git
cd pos-backend
cp .env.example .env
```

Edit `.env` and set at least:

```dotenv
JWT_SECRET=<output of: openssl rand -hex 32>
DOCUMENT_SERVER_URL=http://localhost:8090
DOCUMENT_SERVER_API_KEY=<the same value as document-server's INTERNAL_API_KEY>
```

Then:

```bash
cargo run --bin seed_all   # optional: demo categories, products, suppliers, customers + an admin
cargo run                  # API on http://localhost:8080
```

Open **http://localhost:8080/docs** for the interactive API reference.

The admin the seeder creates is `admin` with the password you set in
`SEED_ADMIN_PASSWORD`. The server refuses to seed `admin@1234` or a placeholder
password while it is reachable from the network.

### With MongoDB

Copy `.env.web.example` instead, and set `DATABASE_TYPE=mongodb`,
`MONGODB_URI` and `MONGODB_DB_NAME`.

## ⚙️ Configuration

All settings come from environment variables (or `.env`). **Every variable is
required: the backend has no built-in defaults.** The server checks them at startup
and exits with the name of the first missing or invalid one.

<details>
<summary><b>All environment variables</b></summary>

| Variable | Purpose |
| --- | --- |
| `DATABASE_TYPE` | `sqlite` or `mongodb` |
| `DATABASE_URL` | SQLite file (required when `DATABASE_TYPE=sqlite`) |
| `MONGODB_URI`, `MONGODB_DB_NAME` | Required when `DATABASE_TYPE=mongodb` |
| `TENANT_MODE` | `single`, or `multi` = many shops on one server (MongoDB only) |
| `APP_ENV` | `development` or `production` |
| `PORT`, `BIND_ADDR` | Listener. The desktop app uses `127.0.0.1` |
| `CORS_ALLOWED_ORIGINS` | Comma-separated browser origins allowed to call the API; empty allows none |
| `JWT_SECRET` | 32+ random characters; signs login tokens |
| `JWT_EXPIRY_HOURS` | How long a login lasts |
| `IDENTITY_AUTH` | `disabled` or `enabled` (sign-in through the SimpleBash identity service) |
| `IDENTITY_JWKS_URL`, `IDENTITY_ISSUER` | Required when `IDENTITY_AUTH=enabled` |
| `IDENTITY_TENANT_ID` | Required when enabled in `single` mode: the one shop whose tokens are accepted |
| `PROVISIONING` | `disabled` or `enabled` (multi-tenant only: the identity service creates shops) |
| `PROVISION_SECRET` | 16+ characters; required when `PROVISIONING=enabled` |
| `EMAIL_SERVICE` | `disabled` or `brevo`. With `brevo`, the `BREVO_*` variables and `RESET_LINK_BASE_URL` are required |
| `DOCUMENT_SERVER_URL`, `DOCUMENT_SERVER_API_KEY` | document-server address and its shared secret (equal to its `INTERNAL_API_KEY`) |
| `GENERATED_DOCUMENTS_DIR` | Where rendered PDFs are cached |
| `RETURN_WINDOW_DAYS` | Days after a sale that a return needs no manager override |
| `AUTO_SEED` | `true` or `false`: run all seeders on startup |
| `SEED_ADMIN_NAME`, `SEED_ADMIN_PASSWORD` | First admin account (its username is always `admin`) |
| `INSTALLATION_ID`, `PLATFORM` | What this installation reports in its record and sync captures |
| `RATE_LIMIT_BURST`, `RATE_LIMIT_REFILL_PER_SEC` | Per-client bucket for every route |
| `RATE_LIMIT_SENSITIVE_BURST`, `RATE_LIMIT_SENSITIVE_REFILL_PER_SEC` | Tighter bucket for `/api/auth`, `/api/system`, `/api/internal` (`429 RATE_LIMITED`). An `/api/internal` call with the right `x-provision-secret` spends none of it, so our own services are held only to the general bucket |
| `RATE_LIMIT_LIVE_BURST`, `RATE_LIMIT_LIVE_REFILL_PER_SEC` | Bucket for `/api/calc` |
| `LOG_FILTER`, `LOG_FORMAT`, `LOG_BODY_CAP_BYTES`, `LOG_SQL`, `LOG_HTTP_BODIES` | Logging (`LOG_FORMAT=json` is used by the desktop app) |

</details>

See [`.env.example`](.env.example), [`.env.desktop.example`](.env.desktop.example)
and [`.env.web.example`](.env.web.example) for annotated templates.

## 📡 API overview

Every route lives under `/api/<module>` and returns a consistent envelope:

```jsonc
// success
{ "success": true,  "data": { … }, "message": "…" }
// error
{ "success": false, "code": "VALIDATION_FAILED", "message": "…", "statusCode": 422 }
```

<details>
<summary><b>Main modules</b></summary>

| Module | Prefix |
| --- | --- |
| Auth & sessions | `/api/auth` |
| Users | `/api/users` |
| Billing (sales, invoices, payments, credit notes) | `/api/billing` |
| Repairs / Print jobs | `/api/repairs`, `/api/print-jobs` |
| Customer advances | `/api/advances` |
| Inventory (products, stock, categories) | `/api/inventory` |
| Customers / Employees | `/api/customers`, `/api/employees` |
| Suppliers / Supplier products / Purchases | `/api/suppliers`, `/api/supplier-products`, `/api/purchases` |
| Reports & analytics | `/api/reports` |
| Live calculations | `/api/calc` |
| Spreadsheet imports / Number sequences | `/api/imports`, `/api/sequences` |
| System setup, backup, sync | `/api/system`, `/api/backup`, `/api/sync` |

</details>

Authentication is an `Authorization: Bearer <token>` header from `POST /api/auth/login`.
Only health, login, the shop-code lookup, first-run setup, a few module-status
stubs and Swagger are public (the internal shop-provisioning route uses its own
shared secret). A test walks every route in the OpenAPI spec and fails if any
other route answers without a token.

<table>
<tr>
<td width="50%">
<img alt="Swagger UI at /docs" src="docs/readme/screenshots/swagger-light.png">
<p align="center"><b>Swagger UI</b> at <code>/docs</code>: every route, try it live</p>
</td>
<td width="50%">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/readme/screenshots/portal-dark.png">
  <img alt="The SimpleBash POS app, the API's main client" src="docs/readme/screenshots/portal-light.png">
</picture>
<p align="center"><b>Its main client</b>: <a href="https://github.com/simplebash-official/pos-frontend">pos-frontend</a></p>
</td>
</tr>
</table>

A ready-made Postman collection is in [`postman/`](postman).

## 🧪 Development

```bash
make check          # fmt, clippy, wasm check, all tests (needs Docker)
cargo test          # all tests
cargo test --test sqlite_integration_test   # one file
```

`make check` starts its own MongoDB in Docker and removes it afterwards. On
Windows, run it inside WSL2: see the
[Windows setup guide](docs/windows-wsl2.md). With
plain `cargo test`, the SQLite, OpenAPI and authorization tests need no external
services, but tests that exercise MongoDB need a reachable instance in
`MONGODB_URI`. They use their own database (the required
`MONGODB_TEST_DB_NAME`, a throwaway `jt*` name), never your real one. CI runs
them against a throwaway MongoDB replica set.

Useful binaries (`cargo run --bin <name>`): `seed_all`, `seed_admin`,
`seed_inventory`, `seed_customers`, `seed_suppliers`, `reset_admin`,
`reset_db`, `create_tenant`.

### Project layout

```
src/
  main.rs         thin binary: config → database → router → serve
  app.rs          router, middleware stack, CORS, Swagger
  core/           config, auth & tenancy middleware, errors, logging, rate limiting
  clients/        SQLite / MongoDB connections, document-server client
  domain/         request/response types shared across modules
  modules/<name>/ one folder per feature: routes.rs → service/ → repository/
  seeds/, bin/    seeders and maintenance tools
crates/
  pos-calc-core/  the money maths, shared with the frontend
  pos-calc-wasm/  WebAssembly build of pos-calc-core
tests/            integration tests (one file per area)
```

## 🚢 Deployment

The [`Dockerfile`](Dockerfile) builds a small, non-root image. Pushes to
`master` build `ghcr.io/simplebash-official/pos-backend:latest` and roll it
out to the SimpleBash server; forks build but never deploy. The tests do not
block that rollout, so follow the
[deploy checklist](docs/deploy-checklist.md) before pushing. The desktop app
compiles this crate as a sidecar instead: see
[pos-desktop](https://github.com/simplebash-official/pos-desktop).

## ❓ FAQ

### What is this repository?
The REST API of SimpleBash POS, an open-source point-of-sale and billing
system for repair and retail shops. It handles billing, repair and print jobs,
inventory, customers, suppliers, staff, money and reports.

### Which databases does it use?
SQLite when it runs inside the desktop app (one shop, fully offline), and
MongoDB on a server. The same binary does both.

### Can one server run many shops?
Yes. Set `TENANT_MODE=multi` (MongoDB only) and every shop's data is kept
separate; shop staff sign in with a shop code.

### Where is the API documentation?
Run the server and open `/docs` for Swagger UI; the OpenAPI 3 spec is served
next to it. See [API overview](#-api-overview).

### Is it free to use?
Yes, under the AGPL-3.0 licence. If you run a changed version for other
people over a network, you must share your changes under the same licence.

## 🤝 Contributing

Issues and pull requests are welcome. Before opening a PR, run `make check`
and add or extend a test for your change. Please keep new routes in the
OpenAPI spec (`#[utoipa::path]`) and the Postman collection.

## 🔒 Security

Please report vulnerabilities privately through
[GitHub's "Report a vulnerability"](https://github.com/simplebash-official/pos-backend/security/advisories/new),
not in a public issue.

## 📄 License

[GNU Affero General Public License v3.0](LICENSE). If you run a modified
version as a network service, you must make its source available to its users.

<div align="center">
<sub>Made in Sri Lanka for the shops that fix our phones and print our photos.</sub>
</div>
