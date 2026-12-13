# redactcheck

Machine-checks PDF redactions. A black box drawn over text doesn't remove the text, and this tool finds what survived:

- **Text under black boxes**: characters still in the file under an opaque shape painted on top, or drawn in the box's own color (black on black). Invisible OCR text layers are included.
- **Removable overlays**: redaction marks that were never applied (`/Redact` annotations), and black Square or Highlight annotations over live text.
- **White-out**: text covered by a white or colored shape.
- **Leftovers**: Info metadata, XMP, earlier revisions kept by incremental saves, embedded files, JavaScript and form fields.

`--strict` adds the checks a burned-in (image-only) redaction must pass: zero extractable glyphs, no metadata, one revision, no annotations, attachments or scripts.

Written in Rust (on `lopdf`), with its own content-stream interpreter: CTM, text matrices, real glyph widths including the standard-14 metrics, form XObjects, clip paths and z-order. It builds as a native CLI and as a dependency-free WebAssembly module (no imports).

Free browser version, which runs locally with nothing uploaded, plus burn-in redaction verified by this checker: **https://redact.tensorust.com**

## Use

```
cargo build --release
redactcheck [--strict] file.pdf|dir ...     # prints "<path>\t<json>" per file; exit 1 if any FAIL
```

## Benchmark

- `bench_xray.tsv`: Free Law Project's labeled x-ray test assets (27 court-filing PDFs). Agrees with the labels on 25. `hidden_text_on_visible_text.pdf` is also an expected failure in x-ray's own tests. In `no_bad_redactions.8.1.pdf`, x-ray deliberately ignores dates, and redactcheck reports dates drawn black-on-black inside black boxes.
- `bench_synth.tsv`: 10 synthetic files from `make_synth.py`: 8 failure cases and 2 correctly redacted controls. The failure modes are text then box, box then black text, white-out, OCR layer under a box, unapplied Redact, black Square and Highlight annotations, and metadata plus an incremental revision (caught in `--strict`). All 8 are detected (7 by default, the metadata/revision case with `--strict`), with 0 leaks on the 2 controls.

## WASM ABI

`rc_alloc(n) -> ptr`, `rc_check(ptr, len, strict) -> json_ptr`, `rc_glyphs(ptr, len) -> json_ptr` (per-page text with an exact box per character), `rc_out_len() -> n`, `rc_free(ptr, n)`.

Build: `cargo build --release --lib --target wasm32-unknown-unknown`. `.cargo/config.toml` sets `getrandom_backend="unsupported"`.

MIT licensed.
