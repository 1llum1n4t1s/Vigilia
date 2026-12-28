---
name: run-vigilia
description: Vigilia（GitHub Actions の状態を見る Rust CLI）のビルド・起動・実行・テスト・動作確認。status / watch / runs / budget を実際に動かして確かめるとき、スクリーンショットの代わりに出力を照合するときに使う。
---

Windows の CLI（画面なし）。`smoke.mjs` がビルドして実行し、終了コードと出力を照合する。パスはリポジトリ直下から。
必要なもの: cargo、bun、`gh auth login` 済みの gh（または `GH_TOKEN`）。

## 実行（driver）

```bash
bun --no-env-file .claude/skills/run-vigilia/smoke.mjs
```

すべて `OK` で終了コード0。既定は公開リポジトリ `1llum1n4t1s/Vigilia` の `v1.0.7` を読むだけ。
別の対象は引数で指定する（`smoke.mjs <rev> <owner/repo>`。期待値は「CI が全部成功したコミット」）。
キャッシュは `%TEMP%\vigilia-smoke-cache` に隔離する。

## 単発の実行

ビルド後の exe は `target/debug/vigilia.exe`。

```bash
cargo build --locked
./target/debug/vigilia.exe status v1.0.7 --repo 1llum1n4t1s/Vigilia
```

終了コード: 0 成功 / 1 失敗 / 2 入力・通信などのエラー / 3 取消 / 6 実行中 / 7 run なし。

## テスト（1モジュールだけ）

```bash
cargo test --locked model::
```

`15 passed`。全件や clippy は AGENTS.md の「必須コマンド」を参照。
