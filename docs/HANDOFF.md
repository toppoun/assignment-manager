# 開発引き継ぎ

開発ルールは [AGENTS.md](../AGENTS.md) を参照する。

## LMS → Notion 専用化

- 作業ブランチは `refactor/lms-notion-only`。L1 は `ffd546205d790b4b10239c3e51665ae9408543a7`。分岐元は `feature/notion-sync` の `6551e2eb1f68d6a259d837e2c1b039442190ef13`。
- Todoist の製品コード、CLI、試験、ベンチマーク、運用文書は分岐元に保存されている。過去の検証結果は `git show feature/notion-sync:docs/HANDOFF.md` で参照できる。
- L2 では GUI・Tauri・Swift UI、Web UI・サーバー、旧ローカル課題 DB を分離した。単一の Rust パッケージに CLI と大学取得・Notion 同期のライブラリを置く。Windows の大学通信・ローカル診断と、macOS の既存運用手順を維持する。

## 取り込みの契約

- HOPPII（WebClass）・Moodle を取得し、検証済みの取得元・スコープ・外部 ID から `v1:` 同期キーを導出する。Notion の授業対応表と課題一覧を読み、取得元ごとに差分と適用可否を判定する。
- 定期適用は対象・取得元・Writer・スキーマ・上限に結び付いた承認を使う。詳細プレビューの `v1-` 計画ハッシュを適用に指定した場合は、再計画で照合する。手動課題の同名・同期限は保留候補として扱う。
- 本番の定期更新は管理済み課題の件名・期限だけを対象とする。手動メモ・完了状態・優先度・本文・既存の授業 Relation を保護する。
- `targets/<対象ID>/state.sqlite3` は AMNS v1（`application_id = 0x414d4e53`、`user_version = 1`、`journal_mode = delete`）。対象 ID を照合し、同期キーとページ ID の一意性を維持する。作成予約を POST 前に保存し、成否が不明な予約を後続の取得で照合する。排他には対象ごとの `run.lock` を使う。
- Notion の通常のリトライ、`Retry-After`、`public_api_request_blocked`、固定送信先と書き込み許可の検査を維持する。大学通信の保護は [大学向け通信ポリシー](WEB-NETWORK-SECURITY.md)、操作・復旧条件は [CLI の説明](../README.md#notion単発cli) と [Notion 同期の復旧手順](NOTION-SYNC-PHASE-3C.md#障害からの復旧) を参照する。

## 既知課題

- Notion の通常の成功応答では、小分けに本文が届き続ける場合、リクエストタイムアウトは本文全体の総期限にならない。500 ms 設定・100 ms ごとに送る合成応答で、3 回の読み取りが分岐元と L1 の双方で約 6.2 秒かかった。429 の遮断理由を読む本文には既存の総期限がある。
- timeout・5xx などで作成が `unknown` になり、後の読み取りでも対応するページを確認できない場合は、取得元が `reconciliation_required` で保留される。作成予約を手動解消する CLI は未実装。明示的な 429・遮断で作成予約を解除した場合も、次回の作成前に同期キーを再照合する。
- Linux 向けの資格情報ストアと状態パスは未実装。現在の非 macOS のパス解決は `LOCALAPPDATA` を使い、Windows・macOS 以外の資格情報アクセスは `unavailable` を返す。大学通信の VPN 経路・DNS・TLS と、WebClass のブラウザー認証・セッション再利用も Linux では未検証。
- Ubuntu での運用と異常終了後の復旧は未検証。運用化の前に同一対象・同一 AMNS v1 で、プロセス終了後のロック解放、作成予約の保持と読み戻し、再起動後の重複防止を一時 DB と合成サーバーで確認する。

## L1 の検証

- 通常版と全機能版で `cargo test --locked --offline`、テスト一覧、`cargo clippy --locked --offline --all-targets -- -D warnings` を確認する。全機能版では `--all-features` を加える。
- macOS の一時ディレクトリはシンボリックリンクを含まない実パスを使用する。lib の並列試験には引き続き `test_spawn_gate.rs` を使う。実 API・資格情報を使う試験は既定の実行から除外する。
- Node は 78 件成功・Chrome の任意試験 1 件 skipped、Python は 8 件成功。L1 時点の application・macOS bridge・Web server・Tauri の各 manifest は同じ macOS で `cargo check --locked --offline --all-targets --all-features` に成功。Windows と Linux の実機検証は未実施。
- 前後の試験一覧、実行ログ、依存グラフ、タイムアウトの再現、照合用の SHA-256 は作業ツリーの `.verification/l1/` に保全した。

## L2 の検証

- Node の WebClass 試験は 2 件成功・任意の Chrome 試験 1 件 skipped。Python の運用ランナー試験は 8 件成功。macOS のシェルスクリプトと plist の構文を確認した。
- 既存の Notion CLI のヘルプは L1 と一致した。AMNS v1 の異種 DB 拒否試験には一時 SQLite の合成 DB を用いた。旧課題 DB を介した認証・通信試験は、取得 API の試験へ移した。通常版・全機能版の試験一覧、分類、ログ、依存グラフは `.verification/l2/` に保全した。

## macOS での比較と Windows 検証への引き継ぎ

macOS 26.6.2・Rust 1.97.1・既定並列。Rust は各段階・各構成で失敗 0、ignored 4。L3 でのコミット照合と合成 CLI の実行結果は `.verification/l3/` に保存する。

| 段階 | 通常版の成功 | 全機能版の成功 | 追跡ファイル | Cargo.lock |
| --- | ---: | ---: | ---: | ---: |
| 整理前 `6551e2e` | 1,058 | 1,129 | 507 | 5 |
| L1 `ffd5462` | 574 | 618 | 320 | 5 |
| L2 | 418 | 462 | 144 | 1 |

- Windows 実機では MSVC 環境で、通常版・全機能版の `cargo test --locked` と Clippy `--all-targets -- -D warnings`、`cargo fmt --all --check`、`git diff --check` を実行する。OS・Rust 版・並列条件・成功／失敗／ignored 件数を記録する。特に Windows 用の CLI・TLS・VPN・診断コードを両構成でコンパイルする。
- 一時ディレクトリの設定と合成 HTTPS で `university-check --fixture`、`init-state --fixture`、`status --fixture`、`sync --dry-run --fixture`、`fixture-apply`、授業対応表の合成プレビューを確認する。AMNS v1 の異種 DB 拒否、既存状態の読み取り、複数プロセス排他と強制終了後の解放、作成予約の照合、計画ハッシュの失効を確認する。
- Windows 固有の合成試験では VPN 経路や TLS・CRL 証跡が不足した際の拒否、Edge 取得と専用プロファイル、`--check-local` と `--check-local --http-probe`、診断 CLI の書き込み制限を重点とする。Node の既定試験は `node --test tests/webclass_edge.test.mjs`。任意の Edge 試験は専用の合成プロファイルとループバックに限定する。Python ランナー試験は `fcntl` を使うため Windows の対象外。
