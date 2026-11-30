# エージェント向け開発ルール

大学の課題管理を自動化する個人用システム。HOPPII（WebClass）・Moodle から課題を取得し、Notion をマスターとして Todoist とメタデータ・完了状態を同期する。現在の進捗と次の工程は [docs/HANDOFF.md](docs/HANDOFF.md) を参照する。この文書には永続的なルールだけを置く。

## 役割と進め方

- 設計・実装方針の策定とレビューは ChatGPT（ユーザー経由）、コード調査・実装・テストは作業エージェントが担当する。
- 各工程は「既存の仕様・コード・テストの確認 → 実装 → 検証 → 報告」の順で進め、報告後はレビューを待つ。レビュー前に次の工程へ進まない。
- 報告では検証済み事項、推測、未検証事項を区別する。失敗・中断した実行を成功に数えない。
- コードと文書が矛盾する場合は独断で解決せず報告する。

## 使用言語

- ユーザーへの進捗報告・調査結果・実装報告・レビュー結果・説明・質問は日本語で行う。
- コードの識別子、エラーの原文、API 名、コマンドは原文のまま記載する。
- コミットメッセージは従来どおり英語で書く。
- 新規文書は原則として日本語で作成する。既存文書は元の言語を維持する。

## 開発原則

- 安全性とデータ整合性を最優先する。推測による紐付けや所有権判定を行わない。
- 責務を明確に分離し、不要な抽象化や過剰な機能追加を避ける。個人用システムとして実用性に見合う設計にとどめる。
- 既存の処理とテスト基盤を可能な限り再利用する。
- エラー原因を特定せずに、リトライ・例外処理・タイムアウト延長で隠さない。
- Windows・macOS・Linux の互換性を考慮する。ある OS 固有の問題を別の OS の結果だけで検証完了としない。

## 安全条件

- 実 API へのアクセス、本番環境への書き込みは事前にユーザーの承認を得る。実 API に接続する probe・example・`#[ignore]` 付きの実環境テストも同様。
- 通常の開発では合成データ、ループバック、一時ディレクトリの StateStore を使う。
- 実環境の資格情報（Windows Credential Manager・macOS Keychain）、実設定、稼働 StateStore、`local/` 配下を無断で読み取らない。
- 秘密情報や課題データをログ・Git・文書に含めない。文書の例は合成 ID だけを使う。
- Notion の手動課題と Todoist の手動タスクを保護する。同名・期限・説明リンクだけで所有権を判断しない。
- 未解決意図の UUID と元ペイロードを保持し、結果不明の操作を証跡なしに確定しない。
- 再送期限、方向別承認、Writer lock、計画ハッシュの保護を維持する。片側だけの再オープンは保留する。
- 同一同期対象に対する稼働 StateStore は一つとする。
- ロック条件・再試行条件・`busy_timeout`・承認やハッシュの版を変更する場合は、変更理由を明示してレビューを受ける。

## Git 操作

- commit、push、merge、rebase、ブランチ作成・切り替えは明示的な指示がある場合だけ行う。
- 作業開始時と報告時に HEAD、ブランチ、作業ツリーの状態を確認して報告する。
- `.gitignore` 対象（`local/`、`*.sqlite3`、`.env` など）を Git に追加しない。

## テスト方針

- テストは合成データとループバック、一時 StateStore だけを使う。通常のテストスイートは外部サービスへ接続しない。
- core は通常版（`cargo test --locked`）と全機能版（`--all-features`、`synthetic-https-fixture` を含む）の両方を検証する。
- 変更後は両構成の Clippy（`--all-targets -- -D warnings`）、`cargo fmt --all --check`、`git diff --check` を実行する。
- 並列実行で失敗するテストは、単独実行の成功だけで解決とみなさない。実行条件（スレッド数、OS、Rust バージョン）と件数を記録する。
- サンドボックス内で一時 DB やループバックが失敗する場合は、原因を報告してから通常権限で再実行する。
- 具体的なコマンドは [README の Checks](README.md#checks) と [docs/HANDOFF.md](docs/HANDOFF.md) を参照する。

## 主要な仕様文書

| 文書 | 内容 |
| --- | --- |
| [docs/TODOIST-SYNC-CLI.md](docs/TODOIST-SYNC-CLI.md) | Todoist 統合同期 CLI、設定、方向別承認、終了コード |
| [docs/TODOIST-COMPLETION-SYNC.md](docs/TODOIST-COMPLETION-SYNC.md) | 完了観測と双方向同期の設計、API 契約、実環境検証記録 |
| [docs/TODOIST-STATE-RECOVERY.md](docs/TODOIST-STATE-RECOVERY.md) | StateStore のバックアップ・復旧・復元・隔離、macOS 並列テストの引き継ぎ |
| [docs/NOTION-SYNC-PHASE-4A.md](docs/NOTION-SYNC-PHASE-4A.md) ほか `NOTION-SYNC-*` | LMS 取得と Notion 同期 |
| [docs/WEB-NETWORK-SECURITY.md](docs/WEB-NETWORK-SECURITY.md) | 大学通信のポリシー |
| [README.md](README.md) | CLI の使い方、アーキテクチャ、ビルドとチェック |
