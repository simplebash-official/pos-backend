# src/modules/ — adding & changing routes

Loaded automatically when working under `src/modules/`. Extracted from the root `CLAUDE.md`. The
per-module architecture and layering rationale is in `src/CLAUDE.md`.

## API docs (OpenAPI/Swagger)

Swagger UI: `http://localhost:8080/docs`. Raw OpenAPI 3.1 JSON: `http://localhost:8080/api-docs/openapi.json`. Generated via `utoipa` + `utoipa-axum` + `utoipa-swagger-ui` — there is no hand-written spec file to fall out of sync.

**The docs are only correct if every route follows this pattern** (see any `modules/*/routes/*_routes.rs` for a working example):
1. Annotate the handler with `#[utoipa::path(get, path = "/foo", tag = "<module>", responses((status = 200, body = ApiResponse<SomeResponseType>)))]` (also add `request_body = ...` / path or query params as needed, and `security(("bearerAuth" = []))` if the route requires `CurrentUser`). Success responses are wrapped in `core::response::ApiResponse<T>`, not the bare domain type — see `core/response.rs`.
2. Response/request payload types (the `T` inside `ApiResponse<T>`, and any request body type) need `#[derive(utoipa::ToSchema)]` alongside `serde::Serialize`/`Deserialize`.
3. Register the handler in that module's `router()` via `OpenApiRouter::new().routes(routes!(handler_one, handler_two, ...))` — **never** mount a handler with plain `axum::routing::get/post/...` inside a module's `router()`, since only handlers passed through the `routes!()` macro get collected into the OpenAPI document.

`tests/openapi_test.rs` asserts `/api-docs/openapi.json` contains a path for every module and that `/docs/` serves — run it after adding a module or route to catch a handler that was wired with plain `axum::routing` instead of `routes!()`.

**Postman collection** (`postman/backend.postman_collection.json`, environments in `postman/Developement.postman_environment.json`/`Production.postman_environment.json`): a hand-maintained companion to the OpenAPI spec above — nothing generates it, so **any time a route is added, removed, or has its path/method/params/body shape changed, update this file in the same change**. Mirror the existing conventions: one folder per module (matching `core::constants::modules`), sub-folders per `routes.rs` section banner (e.g. Inventory's `Module`/`Overview`/`Products`/`Stock`/`Categories`/`Subcategories`, in the same order as `routes.rs`), one request per handler named after what it does (not the HTTP method). Query params go in the URL's `query` array with a `description` explaining what each one filters/sorts and `"disabled": true` for every optional one (so the raw URL stays a realistic fully-populated example while the actual request only sends what's enabled) — required params like `page`/`limit` stay enabled. Request bodies are `raw`/`json` with realistic example values, never empty placeholders. Reuse an existing collection variable (`{{categoryKey}}`, `{{productKey}}`, `{{supplierKey}}`, etc. — see the collection's top-level `variable` array) instead of inventing a new one for the same concept. Every request inherits the collection-level Bearer auth; only note per-request auth requirements in its `description` when they differ from the norm (e.g. admin-gated or permission-gated routes — see the collection `info.description` for the general rule). Edit the file directly as JSON rather than requiring Postman itself to make small updates: it round-trips losslessly through `json.load`/`json.dumps(..., indent=2, ensure_ascii=False)` in Python (the file is raw UTF-8 with no trailing newline; `ensure_ascii=True` would rewrite every non-ASCII character and bury your additions in a noisy diff), which is the safest way to make a small addition without reformatting the whole file.

## The shape of a new route

Existing routes differ from each other and stay as they are: clients depend on their replies, so an old shape changes only together with every client. A new route follows these rules:

- **Create** answers 201 with the saved record.
- **A paged list** is flat: the rows under the resource's plural name, then `total`, `page`, `limit`, `totalPages`. Use `core::utils::calculate_pagination` and `total.div_ceil(limit)`, so an empty list has `totalPages` 0. Send the rows once.
- **The path names a record by its `key`**, never by its database id.
- **Delete** is `DELETE /{key}`. Several at once is `DELETE /batch` with the keys in the body, and answers `domain::bulk_delete::BulkDeleteResponse`, which says what was kept and why.
- **An edit of a shared record** requires `If-Match` (`IfMatch::required`) and answers an older version with `AppError::version_conflict`.
- **Typed fields** are checked with the helpers in `core::utils` (`clean_text`, `parse_day`, `validate_email`, `validate_phone`), not with a copy.

**No duplicate endpoints.** One job has one route. The 2026-12-27 audit found seven duplicate or near-duplicate routes and helpers, and the copies had drifted apart: one skipped the permission and showed cost prices, one counted deleted products.
- Before adding a route, search for one that already does the job: the generated OpenAPI document (`/docs`), the module's `routes/`, and the callers in `../frontend/src` and `../accountant-mobile/lib`. If one is close, extend it (a filter, a field) instead of adding a second.
- One way to edit a record: `PUT` with the whole record or `PATCH` with the changed fields, never both.
- When two routes really must return the same data, both call the same service function, with the same permission and the same hiding of cost prices.
- A route replaced by another is deleted in the same change, with its request type, service function, tests and Postman entry. A route nobody calls is not kept "just in case". Check older desktops and the phone app before deleting.

**Who may read:** repair and print job lists, details and stats need only a valid sign-in, because every role works on jobs; writes, slips and the ready-made service lists need `repairs:write` or `print_jobs:write`. Before adding a role that does not hold both, give the job reads their own permission first. A new route names a permission for reads too.

**Deleting a job** (`job_tickets/service/delete_ticket.rs`, one path for repairs and print jobs): needs `jobs:delete` (Admin and Manager), `If-Match` and `{reason, heldAdvanceCents}`. A billed or handed-back job is refused; money is never touched, so the caller names the advance money that stays held and gets 409 `JOB_ADVANCE_CHANGED` when that figure is no longer right. The delete and the freed warranty claim are one transaction. The job keeps its last status and gains `deletion {reason, deletedByName, deletedAt}`; `GET /jobs?stage=deleted` lists such jobs, and opening one by key returns it. Every other list, count and report leaves it out. A new internal read of a job uses the live-only read. Tests: `tests/job_delete_test.rs`.

## Live-calculation routes (`modules/calc/`)

A new calculator is a pure engine in its domain module plus a route in `calc/` (see `src/CLAUDE.md`, "Live calculations"). Besides the usual `utoipa` + `routes!()` wiring and Postman entry (folder `Calc`), it must: require the same permission as the write it previews, use `Option` for fields still being typed, return blockers as codes, never write the database (reading what it depends on, such as the drawer or an invoice, is fine), and add a golden request/reply pair in `tests/calc_test.rs`.
