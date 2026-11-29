# 配布ターゲット

[release-process.md](release-process.md) の詳細。

- ターゲット: Windows x64（`x86_64-pc-windows-msvc`）、macOS Apple Silicon（`aarch64-apple-darwin`）、Linux x64 / arm64（`x86_64-unknown-linux-gnu` / `aarch64-unknown-linux-gnu`）。macOS Intel・Windows arm64 は対象外。Windows 版は CRT を静的リンクする（`.cargo/config.toml` の `+crt-static`。VC++ 再頒布パッケージを不要にするため。`RUSTFLAGS` 環境変数を設定すると無視されるので、workflow で設定しない）。ターゲット表は `release.yml` の matrix・`scripts/Publish-R2.ps1`・`install.ps1` / `install.sh`・`tests/Test-Install.ps1` で揃える。
