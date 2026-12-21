# Push payload contract (Digital Accountant mobile app)

What the app (`pos/accountant-mobile`) expects from the push sender. **The backend does not send
pushes yet** (`PushDispatchPayload` in `src/domain/notifications/push.rs` is defined but unused);
this is the contract the future FCM sender must follow. The app is strict: a message that breaks
it is reported and dropped, never repaired or defaulted.

This repo is public: no keys, tokens or addresses here.

## Devices

- `POST /api/notifications/devices` registers the phone's FCM registration token.
- `DELETE /api/notifications/devices/{deviceId}` removes it. The app calls it before the tokens
  are cleared on sign-out, so it can still authenticate. A failed call is not retried: the sender
  must treat an `UNREGISTERED` / `NOT_FOUND` answer from FCM as a removed device.
- The device key is per user inside the shop database. After a shop switch the previous shop keeps
  the old registration; the sender should stop using it when FCM reports the token invalid.
- Send through FCM HTTP v1 to the registration token. The app reads the deprecated
  `getToken` / `onTokenRefresh`; it does not use Firebase Installation IDs (FID).

## FCM message

All values in `data` are **strings**. Structured fields are JSON-encoded strings.

| `data` key | Required | Value |
| --- | --- | --- |
| `id` | yes | The notification's own id (not FCM's message id). |
| `format` | yes | `standard`, `rich_media`, `interactive`, `live_ongoing`, `time_sensitive`, `badge_only` |
| `purpose` | yes | `transactional`, `behavioral`, `communication`, `promotional`, `location_based`, `system` |
| `urgency` | yes | `low`, `standard`, `high`, `time_sensitive`, `critical` |
| `mechanism` | no | `remote`, `local`, `silent`. Without it: a message with a `notification` block is `remote`, a data-only one is `silent`. |
| `notificationKey` | when `actions` is set | The key the app sends to `POST /api/notifications/{key}/action`. |
| `shopId` | no | The app drops a message whose shop is not the open one. |
| `route` | no | A path from the allow-list below; anything else is rejected. |
| `badgeCount` | for `badge_only` | Integer as a string. |
| `title`, `body` | for visual formats | Or the FCM `notification` block's title and body. |
| `media` | for `rich_media` | `{"url","mimeType","kind"}`; `url` must be `https`; `kind` is `image` or `gif` (shown), `audio`/`video` (not rendered). |
| `actions` | for `interactive` | `[{"id","label","kind","destructive","requiresUnlock","inputPlaceholder"?}]`; `id` is `approve`, `reject`, `snooze`, `mark_read` or `reply`; `kind` is `button` or `text_input`. |
| `liveUpdate` | for `live_ongoing` | `{"activityKey","phase","statusText","progress"?,"maxProgress"?,"chronometerStart"?}`; `phase` is `started`, `updated`, `ended`. |

Allowed `route` values: `/`-paths of the app: home, activity, movers, pipeline, technicians,
warranty, urgent, reports (+ sales, profit, customers, staff), inventory, money (+ receivables,
advances, cash, cash movements, accounts), alerts, alert settings, and by id `/alerts/{id}`,
`/invoice/{id}`, `/inventory/products/{id}`, `/money/receivables/{id}`,
`/money/cash/shifts/{id}`. Query strings are allowed on those; schemes and hosts are not. The
list is `lib/features/push/domain/push_route.dart`.

### Android channel

Set `android.notification.channel_id` to the channel for the message, or the OS shows it on the
manifest default `transactional`: `transactional`, `behavioral`, `communication`, `promotional`,
`location_based`, `system`, `urgent_critical` (for `time_sensitive` format or urgency, and
`critical`). The app creates all channels at start-up.

### Settings the sender must apply

Quiet hours, "time-sensitive alerts" and the per-category switches are stored with the user's
settings and are **not** applied to a remote push on the phone. The sender applies them. On the
phone, quiet hours apply only to the shop-location reminders the app makes itself.

## What the app does with a message

- Signed out, or for another shop: dropped.
- Foreground: an in-app banner (one at a time, queued in order, duplicates by `id` ignored).
- Background/killed: the OS notification (from the `notification` block, or built by the app for
  data-only messages).
- Interactive buttons call `POST /api/notifications/{notificationKey}/action` with the button's
  `id` (and `replyText` for `reply`), also when the app is not running.

## Not verified

- iOS: not built or run (no Windows build); no `aps-environment` entitlement,
  `GoogleService-Info.plist` or native Live Activity handler exists. Interactive iOS buttons are a
  fixed Approve / Reject / Reply set.
- Nothing here has been exercised end to end with a real FCM send.
