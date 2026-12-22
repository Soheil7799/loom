# Third-party licences

loom itself is GPL-3.0-or-later (`LICENSE`); releases up to 0.8.2 were MIT. The `loom` program also contains:

- **GPUI** (Zed Industries) and **cosmic-text** (System76), patched and built through
  [libnevis](https://github.com/Soheil7799/libnevis): Apache-2.0, `APACHE-2.0.txt`.
- **libghostty-vt** (the terminal engine, Ghostty): Apache-2.0 bindings (`APACHE-2.0.txt`)
  over Ghostty's MIT code (`MIT-ghostty.txt`).
- **The fonts** Onest, JetBrains Mono and Vazirmatn: SIL Open Font License 1.1,
  `../fonts/OFL-*.txt`.
- **Lucide icons**: ISC, `ISC-lucide.txt`.
- **File icons**: Catppuccin's, MIT, `../icons/LICENSE-catppuccin`.
- **tinyasr** (speech to text on this computer): GPL-3.0-or-later, as loom (`LICENSE`). Its
  models are not built in: loom downloads the one chosen in the settings (GPL-3.0-or-later;
  Silero VAD, MIT) from Hugging Face.

The notices of every crate built in are in `THIRD-PARTY.txt`, which `ci/third-party.py` writes
into each release from the crates' own sources.
