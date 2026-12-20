# DonghuaKu � Anichin API Rust

Layanan REST metadata berbasis Axum, Tokio, Reqwest dan Scraper. Paket ini mengikuti PRD 1.0. Tidak ada frontend, pengunduhan video atau pengambilan konten yang memerlukan autentikasi.

## Menjalankan

Gunakan Rust stable dan Cargo. Dari folder yang berisi Cargo.toml jalankan:

    cargo test
    cargo run

Alternatif Docker dengan Redis lokal:

    docker compose up --build

Alamat lokal default adalah http://127.0.0.1:3000. Tanpa konfigurasi sumber, adapter fixture menyajikan HTML contoh lokal. Ini bukan katalog Anichin aktual.

    curl http://127.0.0.1:3000/health
    curl http://127.0.0.1:3000/api/v1/home
    curl "http://127.0.0.1:3000/api/v1/search?q=legenda%20awan&page=1"
    curl http://127.0.0.1:3000/api/v1/donghua/awan
    curl http://127.0.0.1:3000/api/v1/donghua/awan/episodes
    curl http://127.0.0.1:3000/api/v1/episodes/awan-episode-1

GET /api/v1/genres dan /api/v1/genres/fantasi menyediakan daftar dan filter genre. Katalog mendukung page 1-10000. Query q maksimal 100 karakter. Parameter provider harus sesuai dengan adapter aktif. Detail kontrak tersedia di /openapi.json. Endpoint /metrics berisi penghitung proses. Batasi akses metrik di proxy.

## Konfigurasi sumber

Gunakan .env.example sebagai daftar variabel proses. Cargo tidak memuat .env secara otomatis. Compose hanya memetakan variabel dalam docker-compose.yml. Untuk sumber berizin, tetapkan DEFAULT_PROVIDER=anichin, ANICHIN_BASE_URL ke origin HTTPS resmi dan ALLOWED_HOST ke nama host yang sama tanpa skema. Redirect ditolak. Gunakan jaringan dengan akses keluar terbatas ke sumber tepercaya. Periksa kesesuaian path dan selector HTML dengan sampel berizin sebelum produksi.

Cache memori dapat dilengkapi Redis melalui REDIS_URL. TTL dalam detik mengikuti PRD. Setiap origin perlu ruang Redis terpisah. Jika Redis tidak tersedia, cache lokal tetap digunakan. Respons 429 atau 503 dengan Retry-After dari sumber dapat menjeda akses provider. API mengembalikan 503 saat jeda berlaku untuk permintaan yang tidak ditemukan di cache. Pembatasan IP klien menghasilkan 429.

## Verifikasi PRD

| Bagian | Pemeriksaan |
|---|---|
| FR-001 sampai FR-005 dan health | cargo test mvp_http_contract |
| Parser, duplikasi episode, validasi, error, cache | cargo test |
| Kegagalan HTTP sumber dan retry | cargo test provider::tests |
| 10, 50 dan 100 klien | cargo test --release --test load -- --ignored --nocapture |
| Format dan lint | cargo fmt --all -- --check dan cargo clippy --all-targets |
| Audit | cargo install cargo-audit --locked lalu cargo audit |
| Rilis | cargo build --release dan docker compose up --build |

Tes mvp_http_contract menjalankan dua server loopback dalam proses Rust. Server HTML lokal menggantikan situs eksternal hanya dalam tes. Adapter Anichin menggunakan Reqwest untuk mengaksesnya. Uji beban hanya menggunakan fixture dan tidak mengakses Redis atau Anichin. Lima gelombang per jumlah klien menghasilkan 1.600 sampel di luar pemanasan. Target P95 adalah di bawah 100 ms dengan cache dan di bawah 3 detik tanpa cache. Hasil fixture tidak mengukur latensi situs eksternal.

Simpan Cargo.lock setelah resolusi dependensi pertama. Workflow .github/workflows/ci.yml memeriksa build, tes, audit, Docker dan Redis. Belum ada hasil kompilasi, tes Rust, audit, pengukuran performa, atau verifikasi sumber eksternal dalam paket ini. Kriteria kelulusan MVP masih terbuka.

## Hasil GitHub Actions

Arsip rust-checks memuat Cargo.lock dan log dari langkah yang sempat berjalan. Jika format gagal, rustfmt.patch berisi usulan perubahan dan workflow menahan paket biner. Setelah semua pemeriksaan wajib lulus, arsip DonghuaKu-linux-x86_64 memuat tar.gz berisi aplikasi Linux dengan fixture tertanam, checksum, dokumentasi dan konfigurasi contoh. CI hanya menguji fixture lokal. Evaluasi target beban ada dalam load.log dan harus ditinjau terpisah. Akses sumber eksternal dan pemantauan ketersediaan belum termasuk validasi CI.

## Alternatif metadata TVmaze

Jalankan DEFAULT_PROVIDER=tvmaze docker compose up --build di Bash. PowerShell: $env:DEFAULT_PROVIDER="tvmaze" lalu docker compose up --build. Gunakan GET /api/v1/search?q=perfect%20world dan /api/v1/donghua/tv-54894. Detail episode memakai slug yang dikembalikan daftar episode. Adapter mengambil empat serial pilihan, dua judul per halaman. Pencarian dan genre terbatas pada katalog tersebut. Data bisa parsial ketika sumber gagal. Snapshot lokal bertahan 10 menit. Tidak menyediakan video atau subtitle.

Data serial dan episode diadaptasi dari [TVmaze](https://www.tvmaze.com/) di bawah [CC BY-SA](https://www.tvmaze.com/api#licensing). Tampilkan tautan sumber TVmaze dan pertahankan lisensi serupa untuk redistribusi data adaptasi.

## Anichin dan subtitle

HTTP 401 atau 403 dari sumber menghasilkan HTTP 502 dengan kode PROVIDER_ACCESS_DENIED tanpa percobaan ulang. Domain pengantar tidak menyediakan katalog. Gunakan hanya origin katalog yang memberi akses. Pada detail episode Anichin, subtitle_label bernilai "id" jika judul menyebut Sub Indo atau Subtitle Indonesia, dan null jika tidak diketahui. Ini hanya penanda judul, bukan pemeriksaan trek atau berkas subtitle. Tidak ada pengunduhan atau penyajian video.

Pada anichin.moe, serial berada di /{slug}/. Rute publik DonghuaKu tetap /api/v1/donghua/{slug}. Untuk rilis bernomor, gunakan episode_slug untuk /api/v1/episodes/{slug}. Slug serial yang diturunkan dari pola -episode-N dapat berbeda untuk judul khusus. Label id pada kartu atau daftar episode berasal dari teks halaman. Akses browser tidak menjamin izin atau akses server.
