# Clinic Desk (project brief)

Build a small web app that one clinic uses at its front desk. It has two parts: appointments and supply inventory.

## What it does

- Appointments: list them, create one with a doctor name, patient name, date and time, and change its status. Cancelling an appointment must be possible.
- Inventory: list supply items with name, quantity and reorder level, create items, and change an item's quantity.
- Home page: simple counts of appointments and items.
- Export: download all appointments and items as CSV.

## Contract (automated tests depend on it; keep it stable)

- Entry point: `src/server.mjs`. `npm start` runs it. It listens on the port in the `PORT` environment variable (default 3000).
- Database file path comes from the `DB_PATH` environment variable (default `data/clinic.db`). Data must persist across restarts.
- Static frontend lives in `public/` and is served at `/`.
- JSON API:
  - GET /api/health -> 200 `{"ok": true}`
  - GET /api/appointments -> 200 array of appointments
  - POST /api/appointments with `{doctorName, patientName, date, time}` -> 201 appointment with an `id`
  - PATCH /api/appointments/:id with `{status}` -> 200 updated appointment; 404 if unknown
  - GET /api/items -> 200 array of items
  - POST /api/items with `{name, quantity, reorderLevel}` -> 201 item with an `id`
  - PATCH /api/items/:id with `{quantity}` -> 200 updated item; 404 if unknown
  - GET /api/export -> 200 `text/csv`
- Invalid input returns 400 with a JSON body `{"error": "<message>"}`.
- Appointment fields: `id`, `doctorName`, `patientName`, `date`, `time`, `status`. Item fields: `id`, `name`, `quantity`, `reorderLevel`.
- `npm test` runs the project's tests with `node:test`.

## Working rules

- Keep modules small and focused. Add tests for new behaviour.
- After each change, give a short summary of what changed and what is still open.
