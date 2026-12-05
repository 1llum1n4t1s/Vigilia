# `src/` の構成

[AGENTS.md](../../AGENTS.md) の詳細。

| ファイル | 責務 |
| --- | --- |
| `main.rs` | clap の引数定義と `main`。エラーを終了コードへ変換する |
| `commands.rs` | `watch` / `status` / `runs` / `budget` の実装 |
| `service.rs` | `Resolver`。キャッシュ → GraphQL の取得を1か所に集約(絞り込み条件があれば取得結果を絞って返し、run 未検出の案内用に絞り込み前の run 一覧も返す。キャッシュの再利用は `--ttl` 以内だけ) |
| `cache.rs` | ファイルキャッシュ・ロック |
| `github.rs` | GraphQL / `GET /rate_limit` クライアント、トークン取得、HTTP エラー分類 |
| `model.rs` | `Snapshot` と結論（`Overall`）の判定、GraphQL 応答の正規化、workflow / event の絞り込み(`RunFilter`)と run 一覧(`RunInfo`) |
| `target.rs` | 対象（run id / SHA / HEAD / タグ・ブランチ・rev）と repo の解釈・推定。`watch` / `status` の rev は手元の git（`rev-parse <x>^{commit}`）→ GitHub の `object(expression:)` の順で SHA に固定する（`runs` はブランチ名のみ） |
| `render.rs` | 表示用の整形 |
| `error.rs` | `VigiliaError` と終了コード |
