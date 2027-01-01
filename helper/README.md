# donmai-translator

The manga translator's helper program. Donmai Library starts it, talks to it over stdin and stdout, and ends it.

## Install and release

`.github/workflows/translator.yml` builds the helper, attests the zip and publishes it as the release `translator-<version>`. **Install translator** in the app downloads that release, confirms the attestation with `gh`, and saves it in `%LOCALAPPDATA%\donmai-library\translator`.

**Raise `version` in `Cargo.toml` with every change to the helper**: a published version is never built again. An app built by GitHub Actions takes the helper from its own repository; other builds from `136MasterNR/donmai-library`.

## Build

Needs the Rust in the root's `rust-toolchain.toml`, Visual Studio's C++ tools, LLVM 22.1.8 or later, CMake, Ninja and NASM.

Koharu is tested with its own locked versions, so start from them. Copy `Cargo.lock` from [Koharu at the pinned commit](https://github.com/koharu-rs/koharu/tree/4dc98057d059a5c4ad4384f3005892a1ab9cf222) into this folder, then:

```
cargo build --release
```

Commit the `Cargo.lock` that results. Put `donmai-translator.exe`, with any DLLs the build leaves beside it, next to `donmai-library.exe`. To try a build elsewhere, set `DONMAI_TRANSLATOR` to its path.

## Protocol

One JSON object per line in. A page job has `input`, `output`, `level`, `target`, `sfx`, `detect`; a model download has only `download`, the level. One line out per job, after the prefix `donmai:`: `{"ok":true,"translated":true}`, `{"ok":true,"japanese":true}` for a `detect` job, or `{"ok":false,"error":"…"}`. Before it may come any number of `{"progress":{…}}` lines, with `id`, `name`, `completed`, `total`, `finished` and `failed` of a file being downloaded.

## Log

The app and the helper's stderr share `donmai-translator.log`, beside the app's config file. **Open translator log** in Settings opens it. Set `RUST_LOG` for more detail.

## License

Koharu is MIT or Apache-2.0. The models and runtimes it downloads have licenses of their own; check them before shipping this helper in a release.
