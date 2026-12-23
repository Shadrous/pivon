# Build and package Pivon

Build with Cargo. To stage the pinned `llama.cpp` b12387 runtime and optional relocatable SearXNG from this checkout, use `cargo xtask prepare-runtimes`. This step downloads runtime artifacts. Model weights are separate.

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
git clone --config core.autocrlf=false https://github.com/Shadrous/searxng-windows.git bin\searxng
git -C bin\searxng checkout --detach 2664e5018252a114cb6f0717e974b57ec1f9408d
uv venv --python C:\Python314\python.exe bin\searxng\.venv
uv pip install --python bin\searxng\.venv\Scripts\python.exe --requirement scripts\searxng_runtime_requirements.txt
cargo xtask prepare-runtimes
powershell -ExecutionPolicy Bypass -File .\scripts\build_release.ps1 -Version "0.5.0" -OutputDir "dist/release-0.5.0"
```

The pinned Windows commit (`2664e5018252a114cb6f0717e974b57ec1f9408d`) comes from [searxng-windows](https://github.com/Shadrous/searxng-windows), a native Windows port of SearXNG; it is not in upstream `searxng/searxng`. The SearXNG source checkout, x64 CPython 3.14.4 at `C:\Python314`, and its pinned virtual environment are build inputs only; `scripts/prepare_searxng_runtime.ps1` (also invoked by `cargo xtask prepare-runtimes`) validates them and bundles a relocatable runtime that does not need a system Python installation. The result must match the digest in `scripts/searxng_runtime.lock.json`, which needs [uv](https://docs.astral.sh/uv/) and unconverted line endings as shown above. The release bundle also depends on the Rust toolchain. Launch `pivon.exe` from its assembled bundle and keep `bin/llama` and `bin/searxng` with it. The release script reports missing artifacts and refuses to overwrite an output folder that is not marked as its own bundle; choose a fresh `-OutputDir` to retain an older package. Model weights are not implied by a successful code build.

For a GUI development build without repackaging, run `cargo xtask prepare-runtimes` (or `scripts/prepare_searxng_runtime.ps1 -StageDebug`) from the repository root, then start the app from `rust/`:

```powershell
cargo run -p pivon-app
```

The debug `pivon.exe` lands in `rust/target/debug`, beside the staged `bin/searxng` tree.

### Unattended setup and eval runner (all platforms)

```bash
cargo run --manifest-path rust/Cargo.toml -p pivon-app -- setup --help
cargo run --manifest-path rust/Cargo.toml -p pivon-xtask -- jsonl --config /path/to/profile.toml
```

`pivon setup` provisions the default profile without opening a window. The GUI is the primary setup flow. `xtask jsonl` reads one `{"prompt":"..."}` per line and sends each through the normal Send path in a fresh conversation, denying approvals.
