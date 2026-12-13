# Build and package Pivon

Build with Cargo. To stage the pinned `llama.cpp` b12387 runtime and optional relocatable SearXNG from this checkout, use `cargo xtask prepare-runtimes` — the canonical pinned-runtime path on every platform. It consumes `scripts/llama_runtime.lock.json` (tag, build, per-platform assets with SHA-256, and required files); to move the pin, edit that lock and re-run xtask. `scripts/update_llama.ps1` is only a legacy Windows mirror consuming the same lock for the `windows-x64` assets. This step downloads runtime artifacts. Model weights are separate.

### macOS (Apple Silicon)

```bash
git clone https://github.com/Shadrous/pivon.git
cd pivon
cargo xtask prepare-runtimes
cargo run --manifest-path rust/Cargo.toml -p pivon-app
```

`cargo xtask prepare-runtimes` downloads and SHA-256 verifies the pinned `llama.cpp` Metal build (`b12387`) into `bin/llama-macos-arm64-b12387/` and assembles a relocatable upstream `searxng/searxng` runtime (bundled with `python-build-standalone`) into `rust/target/debug/bin/searxng/` (pass `--release` to stage beside release binaries).

### Linux (x86_64 / aarch64)

```bash
git clone https://github.com/Shadrous/pivon.git
cd pivon
cargo xtask prepare-runtimes            # pass --cpu-fallback on x86_64 without Vulkan
cargo run --manifest-path rust/Cargo.toml -p pivon-app
```

This downloads and verifies the pinned `llama.cpp` Vulkan build (`b12387`, or CPU fallback on `linux-x64`) into `bin/llama/` and stages the relocatable upstream `searxng/searxng` runtime into `rust/target/debug/bin/searxng/`.

### Windows (x64)

Clone the repository, prepare the pinned SearXNG build inputs, and build the Windows release bundle with PowerShell:

```powershell
git clone https://github.com/Shadrous/pivon.git
Set-Location pivon
git clone https://github.com/Shadrous/searxng-windows.git bin\searxng
git -C bin\searxng checkout --detach 2664e5018252a114cb6f0717e974b57ec1f9408d
& C:\Python314\python.exe -m venv bin\searxng\.venv
& bin\searxng\.venv\Scripts\python.exe -m pip install --requirement scripts\searxng_runtime_requirements.txt
cargo xtask prepare-runtimes
powershell -ExecutionPolicy Bypass -File .\scripts\build_release.ps1 -OutputDir "dist\release-0.1.0"
```

The pinned Windows commit (`2664e5018252a114cb6f0717e974b57ec1f9408d`) comes from [searxng-windows](https://github.com/Shadrous/searxng-windows), a native Windows port of SearXNG; it is not in upstream `searxng/searxng`. The SearXNG source checkout, x64 CPython 3.14.4 at `C:\Python314`, and its pinned virtual environment are build inputs only; `scripts/prepare_searxng_runtime.ps1` (also invoked by `cargo xtask prepare-runtimes`) validates them and bundles a relocatable runtime that does not need a system Python installation. The release bundle also depends on the Rust toolchain. Launch `pivon.exe` from its assembled bundle and keep `bin/llama` and `bin/searxng` with it. The release script reports missing artifacts and refuses to overwrite an output folder that is not marked as its own bundle; choose a fresh `-OutputDir` to retain an older package. Model weights are not implied by a successful code build.

### Version and packaged configuration (Windows pending native verification)

Version rule: `scripts/build_release.ps1` and `scripts/package_msix.ps1` derive the package version from `[workspace.package] version` in `rust/Cargo.toml` (currently `0.1.0`) when `-Version` is omitted, by a simple regex parse in PowerShell with no new dependencies. An explicit `-Version` (exactly three numeric components, MSIX-bound checked) overrides the derivation. The MSIX identity version is the derived three-part version plus a fourth component of `0` (for example `0.1.0.0`); the `AppxManifest.xml` template value `0.0.0.0` is a placeholder patched at pack time. The documentation change has not been executed on Windows — verify the derivation, bundle, and MSIX pack on a native Windows machine before relying on it.

Packaged configuration: `rust/config/default.toml` is canonical and the single template source. `build_release.ps1` copies it into the bundle as `config/default.toml`, and `package_msix.ps1` verifies the bundled copy hashes to the same canonical file. The former `windows/packaging/default.toml` template was removed (canonical wins): on Windows first-run the island latch edge therefore defaults to `top` instead of the former packaged `right` (configurable in Settings; existing installs are unaffected), and the packaged `system_prompt` is the canonical text. Windows execution remains pending native verification — run the Windows CI packaging fixture tests and a native bundle/MSIX build before relying on this.

For a GUI development build without repackaging, run `cargo xtask prepare-runtimes` (or `scripts/prepare_searxng_runtime.ps1 -StageDebug`) from the repository root, then start the app from `rust/`:

```powershell
cargo run -p pivon-app
```

The debug `pivon.exe` lands in `rust/target/debug`, beside the staged `bin/searxng` tree.

### Rust CLI (all platforms)

```bash
cargo run --manifest-path rust/Cargo.toml -p pivon-cli -- --help
cargo run --manifest-path rust/Cargo.toml -p pivon-cli
```

The CLI accepts `--config <path.toml>` for a specific configuration file and `--prompt <text>` for a single prompt. Use `/help` in the interactive prompt for the command list and `--version` for the CLI version. The GUI is the primary setup flow.
