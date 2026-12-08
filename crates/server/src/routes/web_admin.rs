//! Halaman web admin sederhana (Fase 4) tanpa framework berat.
//! Digunakan staf IT untuk melihat audit log, tempat sampah, dan daftar akun langsung dari browser.

use axum::response::Html;

pub async fn admin_ui_page() -> Html<&'static str> {
    Html(
        r#"<!DOCTYPE html>
<html lang="id">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>ArsipSync — Panel Admin</title>
<style>
  body { font-family: system-ui, sans-serif; margin: 24px auto; max-width: 1080px; color: #1f2937; padding: 0 16px; }
  h1, h2 { margin-bottom: 8px; }
  .card { border: 1px solid #d1d5db; border-radius: 8px; padding: 16px; margin-bottom: 20px; background: #fff; }
  .row { display: flex; gap: 8px; flex-wrap: wrap; margin-bottom: 12px; }
  input, select, button { padding: 8px 10px; border: 1px solid #cbd5e1; border-radius: 6px; font-size: 14px; }
  button { background: #1d4ed8; color: #fff; border: none; cursor: pointer; }
  button.secondary { background: #475569; }
  table { width: 100%; border-collapse: collapse; font-size: 13px; }
  th, td { border-bottom: 1px solid #e5e7eb; text-align: left; padding: 8px; }
  th { background: #f8fafc; }
  .hidden { display: none; }
</style>
</head>
<body>
  <h1>ArsipSync — Panel Admin</h1>
  <div id="loginCard" class="card">
    <h2>Login Admin</h2>
    <div class="row">
      <input id="username" placeholder="Username admin">
      <input id="password" type="password" placeholder="Kata sandi">
      <button onclick="doLogin()">Masuk</button>
    </div>
    <p id="loginMsg"></p>
  </div>

  <div id="dashboard" class="hidden">
    <div class="card">
      <h2>Audit Log</h2>
      <div class="row">
        <input id="fUser" placeholder="Filter username">
        <input id="fAction" placeholder="Filter aksi (upload, delete, ...)">
        <button onclick="loadAudit()">Muat Ulang</button>
        <button class="secondary" onclick="exportCsv()">Ekspor CSV</button>
      </div>
      <table>
        <thead><tr><th>Waktu (UTC)</th><th>User</th><th>Aksi</th><th>Path</th><th>Hasil</th></tr></thead>
        <tbody id="auditBody"></tbody>
      </table>
    </div>

    <div class="card">
      <h2>Tempat Sampah</h2>
      <button onclick="loadTrash()">Muat Ulang</button>
      <table>
        <thead><tr><th>Nama</th><th>Ukuran</th><th>Dihapus Pada</th><th>Aksi</th></tr></thead>
        <tbody id="trashBody"></tbody>
      </table>
    </div>

    <div class="card">
      <h2>Daftar Akun</h2>
      <button onclick="loadUsers()">Muat Ulang</button>
      <table>
        <thead><tr><th>Username</th><th>Nama Tampil</th><th>Peran</th><th>Status</th></tr></thead>
        <tbody id="usersBody"></tbody>
      </table>
    </div>
  </div>

<script>
let token = '';
async function api(path, opts = {}) {
  opts.headers = Object.assign({}, opts.headers || {}, { 'Authorization': 'Bearer ' + token });
  return fetch(path, opts);
}
async function doLogin() {
  const res = await fetch('/api/v1/auth/login', {
    method: 'POST',
    headers: {'Content-Type': 'application/json'},
    body: JSON.stringify({
      username: document.getElementById('username').value,
      password: document.getElementById('password').value,
      device_name: 'Web Admin'
    })
  });
  const data = await res.json();
  if (!res.ok) { document.getElementById('loginMsg').textContent = data.error || 'Gagal login'; return; }
  token = data.access_token;
  document.getElementById('loginCard').classList.add('hidden');
  document.getElementById('dashboard').classList.remove('hidden');
  loadAudit(); loadTrash(); loadUsers();
}
async function loadAudit() {
  const u = encodeURIComponent(document.getElementById('fUser').value);
  const a = encodeURIComponent(document.getElementById('fAction').value);
  const q = '?limit=100' + (u ? '&user=' + u : '') + (a ? '&action=' + a : '');
  const res = await api('/api/v1/admin/audit' + q);
  const rows = await res.json();
  document.getElementById('auditBody').innerHTML = rows.map(r =>
    `<tr><td>${r.ts_utc}</td><td>${r.username||''}</td><td>${r.action}</td><td>${r.path||''}</td><td>${r.result}</td></tr>`
  ).join('');
}
async function exportCsv() {
  const res = await api('/api/v1/admin/audit?format=csv&limit=5000');
  const blob = await res.blob();
  const a = document.createElement('a');
  a.href = URL.createObjectURL(blob);
  a.download = 'arsipsync-audit.csv';
  a.click();
}
async function loadTrash() {
  const res = await api('/api/v1/trash');
  const rows = await res.json();
  document.getElementById('trashBody').innerHTML = rows.map(r =>
    `<tr><td>${r.name}</td><td>${r.size}</td><td>${r.deleted_at||''}</td><td><button onclick="restoreTrash('${r.id}')">Pulihkan</button></td></tr>`
  ).join('');
}
async function restoreTrash(id) {
  await api('/api/v1/trash/' + id + '/restore', { method: 'POST' });
  loadTrash(); loadAudit();
}
async function loadUsers() {
  const res = await api('/api/v1/admin/users');
  const rows = await res.json();
  document.getElementById('usersBody').innerHTML = rows.map(r =>
    `<tr><td>${r.username}</td><td>${r.display_name}</td><td>${r.role}</td><td>${r.is_active ? 'Aktif' : 'Nonaktif'}</td></tr>`
  ).join('');
}
</script>
</body>
</html>"#,
    )
}
