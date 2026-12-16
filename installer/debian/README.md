# Paket Debian — Oasis (Linux port)

Packaging manual (tanpa `cargo-deb`) memakai `dpkg-deb`, supaya cukup
dengan tool bawaan Debian.

## Build

```bash
# dari root repo
./installer/debian/build-deb.sh
```

Hasil: `installer/debian/oasis_<versi>+port1_amd64.deb`.

Prasyarat build: Rust + `libgtk-4-dev libadwaita-1-dev` (build GUI),
`python3-pil` (konversi ikon `.ico` → PNG), `dpkg-deb`, `fakeroot`.

## Isi paket

- `/usr/bin/oasis` — GUI (dibangun dari `--features linux-gtk --bin oasis-gui`)
- `/usr/share/applications/id.bywan.oasis.desktop`
- `/usr/share/icons/hicolor/{32,48,64,128,256}/apps/id.bywan.oasis.png`
- `/usr/share/doc/oasis/copyright`

## Pasang / lepas

```bash
sudo apt install ./installer/debian/oasis_0.1.47+port1_amd64.deb
sudo apt remove oasis
```

## Catatan

- Versi Debian `0.1.47+port1`: `0.1.47` = versi Cargo.toml, `+port1` =
  penanda port Linux (jangan diklaim 0.1.50).
- Butuh `libgtk-4-1`, `libadwaita-1-0`, `libasound2t64` saat runtime.
- Repositori upstream TIDAK berlisensi; paket ini untuk pemakaian pribadi.
