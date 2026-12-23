const main = document.querySelector('main'), form = document.getElementById('selesai');
const soal = [...document.querySelectorAll('.soal')], status = document.getElementById('status');
const pending = new Map();
let current = 0, chain = Promise.resolve();

const nomor = soal.map((s, i) => {
  const b = document.createElement('button');
  b.type = 'button'; b.textContent = i + 1; b.onclick = () => show(i);
  if (s.querySelector(':checked')) b.className = 'isi';
  document.getElementById('nomor').append(b);
  return b;
});
function show(i) {
  current = Math.max(0, Math.min(i, soal.length - 1));
  soal.forEach((s, n) => s.hidden = n !== current);
  nomor.forEach((b, n) => b.toggleAttribute('aria-current', n === current));
}
document.getElementById('prev').onclick = () => show(current - 1);
document.getElementById('next').onclick = () => show(current + 1);

function flush() {
  chain = chain.then(async () => {
    for (const [question, answer] of [...pending]) {
      try {
        const r = await fetch(main.dataset.url, { method: 'POST', signal: AbortSignal.timeout?.(8000),
          body: new URLSearchParams({ csrf: form.csrf.value, question, answer }) });
        if (r.status === 409) return location.reload();
        if (!r.ok) throw new Error();
        if (pending.get(question) === answer) pending.delete(question);
      } catch { break; }
    }
    status.textContent = pending.size ? 'Belum tersimpan. Periksa koneksi, sedang dicoba lagi.' : 'Tersimpan';
  });
  return chain;
}
main.addEventListener('change', e => {
  pending.set(e.target.name, e.target.value);
  nomor[current].className = 'isi';
  status.textContent = 'Menyimpan…';
  flush();
});
setInterval(flush, 5000);

form.onsubmit = async e => {
  e.preventDefault();
  if (!confirm('Kirim jawaban? Setelah dikirim tidak bisa diubah.')) return;
  await flush();
  if (pending.size) return alert('Masih ada jawaban yang belum tersimpan. Periksa koneksi lalu coba lagi.');
  form.submit();
};

const end = performance.now() + main.dataset.sisa * 1000;
let sent = false;
function tick() {
  const s = Math.max(0, Math.ceil((end - performance.now()) / 1000));
  document.getElementById('waktu').textContent = Math.floor(s / 60) + ':' + String(s % 60).padStart(2, '0');
  if (s === 0 && !sent) { sent = true; form.submit(); }
}
setInterval(tick, 1000);
tick();
show(0);
