# Spesifikasi Protokol API ArsipSync (`/api/v1`)

Semua endpoint (kecuali `/auth/login`, `/auth/refresh`, `/health`) wajib menyertakan header:
`Authorization: Bearer <access_token>`

Transport wajib **HTTPS (TLS 1.2+)** di produksi. Format payload JSON kecuali unggah/unduh biner.

## 1. Autentikasi

- `POST /api/v1/auth/login`
  - Request: `{ "username", "password", "device_name" }`
  - Response: `{ "access_token", "refresh_token", "expires_in_secs", "user", "device_id" }`
  - Catatan: dilindungi rate limit per IP & per username (`429 Too Many Requests`).
- `POST /api/v1/auth/refresh`
  - Request: `{ "refresh_token" }`
  - Response: `{ "access_token", "refresh_token", "expires_in_secs" }` (refresh token dirotasi setiap pembaruan).
- `POST /api/v1/auth/logout`
  - Request: `{ "refresh_token" }` — mencabut perangkat aktif.

## 2. Node, Change Feed, dan SSE

- `GET /api/v1/nodes/{id}/children` — Daftar isi folder (`id=root` untuk folder akar).
- `GET /api/v1/changes?since={seq}&limit=500` — Daftar perubahan berurutan sejak kursor `seq`.
- `GET /api/v1/events` — Stream Server-Sent Events (`event: change`, `data: {"seq": 42}`) untuk notifikasi cepat.
- `POST /api/v1/nodes` — Buat folder/file kosong (`{ "parent_id", "name", "is_dir" }`).
- `PATCH /api/v1/nodes/{id}` — Rename/pindah (`{ "new_parent_id", "new_name", "base_rev" }`). Mengembalikan `409 Conflict` bila `base_rev` tidak cocok.
- `DELETE /api/v1/nodes/{id}` — Soft delete ke tempat sampah.

## 3. Unggah Chunked & Resume

1. `POST /api/v1/uploads`
   - Request: `{ "parent_id", "name", "size", "blake3_hash", "base_version" }`
   - Response: `{ "upload_id", "received": 0, "chunk_size": 8388608 }`
2. `PUT /api/v1/uploads/{id}?offset=N`
   - Body: raw binary chunk (maks 16 MiB per request; standar client 8 MiB).
   - Response: `{ "upload_id", "received": <total_byte_terima> }`
3. `POST /api/v1/uploads/{id}/commit`
   - Request: `{ "blake3_hash" }`
   - Server memverifikasi ukuran dan hash BLAKE3.
   - Jika `base_version` tidak sama dengan `current_version` server → **`409 Conflict`** (client membuat salinan konflik D7).

## 4. Unduh (HTTP Range), Versi, dan Tempat Sampah

- `GET /api/v1/files/{id}/content?version=N`
  - Mendukung `Range: bytes=start-end` → membalas `206 Partial Content` dengan `Content-Range`, `Accept-Ranges: bytes`, dan `ETag`.
- `GET /api/v1/files/{id}/versions` — Daftar versi file.
- `POST /api/v1/files/{id}/restore` — Pulihkan versi lama (`{ "version_no": N }`).
- `GET /api/v1/trash` — Daftar item di tempat sampah.
- `POST /api/v1/trash/{id}/restore` — Pulihkan item dari tempat sampah.

## 5. Administrasi (Khusus Role `admin`)

- `GET /api/v1/admin/users`, `POST /api/v1/admin/users`, `PATCH /api/v1/admin/users/{id}`
- `GET /api/v1/admin/devices`, `POST /api/v1/admin/devices/{id}/revoke`
- `GET /api/v1/admin/audit?user=&action=&from=&to=&path=&format=json|csv`
- `GET /api/v1/health` — Cek kesehatan server & database.
- `GET /admin-ui` — Halaman web admin sederhana.
