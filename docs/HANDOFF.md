# 開発引き継ぎ

開発ルールは [AGENTS.md](../AGENTS.md) を参照する。

## LMS → Notion 専用化

- L1 の作業ブランチは `refactor/lms-notion-only`。分岐元は `feature/notion-sync` の `6551e2eb1f68d6a259d837e2c1b039442190ef13`。
- Todoist の製品コード、CLI、試験、ベンチマーク、運用文書は分岐元に保存されている。過去の検証結果は `git show feature/notion-sync:docs/HANDOFF.md` で参照できる。
- L2 はレビュー後に着手する。候補は GUI・Tauri・Swift UI、既存 Web UI・サーバーと旧ローカル課題管理。CLI の Moodle 取得で使う `secured_sync.rs` や大学通信の検証を継続する。

## 取り込みの契約

- HOPPII（WebClass）・Moodle を取得し、検証済みの取得元・スコープ・外部 ID から `v1:` 同期キーを導出する。Notion の授業対応表と課題一覧を読み、取得元ごとに差分と適用可否を判定する。
- 定期適用は対象・取得元・Writer・スキーマ・上限に結び付いた承認を使う。詳細プレビューの `v1-` 計画ハッシュを適用に指定した場合は、再計画で照合する。手動課題の同名・同期限は保留候補として扱う。
- 本番の定期更新は管理済み課題の件名・期限だけを対象とする。手動メモ・完了状態・優先度・本文・既存の授業 Relation を保護する。
- `targets/<対象ID>/state.sqlite3` は AMNS v1（`application_id = 0x414d4e53`、`user_version = 1`、`journal_mode = delete`）。対象 ID を照合し、同期キーとページ ID の一意性を維持する。作成予約を POST 前に保存し、成否が不明な予約を後続の取得で照合する。排他には対象ごとの `run.lock` を使う。
- Notion の通常のリトライ、`Retry-After`、`public_api_request_blocked`、固定送信先と書き込み許可の検査を維持する。大学通信の保護は [大学向け通信ポリシー](WEB-NETWORK-SECURITY.md)、操作・復旧条件は [CLI の説明](../README.md#notion単発cli) と [Notion 同期の復旧手順](NOTION-SYNC-PHASE-3C.md#障害からの復旧) を参照する。

## 既知課題

- Notion の通常の成功応答では、小分けに本文が届き続ける場合、リクエストタイムアウトは本文全体の総期限にならない。500 ms 設定・100 ms ごとに送る合成応答で、3 回の読み取りが分岐元と L1 の双方で約 6.2 秒かかった。429 の遮断理由を読む本文には既存の総期限がある。
- timeout・5xx などで作成が `unknown` になり、後の読み取りでも対応するページを確認できない場合は、取得元が `reconciliation_required` で保留される。作成予約を手動解消する CLI は未実装。明示的な 429・遮断で作成予約を解除した場合も、次回の作成前に同期キーを再照合する。

## L1 の検証

- 通常版と全機能版で `cargo test --locked --offline`、テスト一覧、`cargo clippy --locked --offline --all-targets -- -D warnings` を確認する。全機能版では `--all-features` を加える。
- macOS の一時ディレクトリはシンボリックリンクを含まない実パスを使用する。lib の並列試験には引き続き `test_spawn_gate.rs` を使う。実 API・資格情報を使う試験は既定の実行から除外する。
- macOS 26.6.2・Rust 1.97.1 の既定並列で、通常版は 1,058 → 574 件、全機能版は 1,129 → 618 件が成功。前後とも各構成で失敗 0、ignored 4。両構成の Clippy、fmt、`git diff --check` も成功。
- Node は 78 件成功・Chrome の任意試験 1 件 skipped、Python は 8 件成功。残存する application・macOS bridge・Web server・Tauri の各 manifest は同じ macOS で `cargo check --locked --offline --all-targets --all-features` に成功。Windows と Linux の実機検証は未実施。
- 前後の試験一覧、実行ログ、依存グラフ、タイムアウトの再現、照合用の SHA-256 は作業ツリーの `.verification/l1/` に保全した。
