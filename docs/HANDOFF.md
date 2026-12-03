# 開発引き継ぎ

開発ルールは [AGENTS.md](../AGENTS.md) を参照する。

## LMS → Notion 専用化

- 作業ブランチは `refactor/lms-notion-only`。L1 は `ffd546205d790b4b10239c3e51665ae9408543a7`。分岐元は `feature/notion-sync` の `6551e2eb1f68d6a259d837e2c1b039442190ef13`。
- Todoist の製品コード、CLI、試験、ベンチマーク、運用文書は分岐元に保存されている。過去の検証結果は `git show feature/notion-sync:docs/HANDOFF.md` で参照できる。
- L2 `691eaa06f17ee36627dee4c556fe8eeefc1737f8` では GUI・Tauri・Swift UI、Web UI・サーバー、旧ローカル課題 DB を分離した。ルートの `Cargo.toml` と `Cargo.lock` 各 1 本で CLI と大学取得・Notion 同期のライブラリを管理する。Windows の大学通信・ローカル診断と、macOS の運用手順を維持する。

## 取り込みの契約

- HOPPII（WebClass）・Moodle を取得し、検証済みの取得元・スコープ・外部 ID から `v1:` 同期キーを導出する。Notion の授業対応表と課題一覧を読み、取得元ごとに差分と適用可否を判定する。
- 定期適用は対象・取得元・Writer・スキーマ・上限に結び付いた承認を使う。詳細プレビューの `v1-` 計画ハッシュを適用に指定した場合は、再計画で照合する。手動課題の同名・同期限は保留候補として扱う。
- 本番の定期更新は管理済み課題の件名・期限だけを対象とする。手動メモ・完了状態・優先度・本文・既存の授業 Relation を保護する。
- `targets/<対象ID>/state.sqlite3` は AMNS v1（`application_id = 0x414d4e53`、`user_version = 1`、`journal_mode = delete`）。対象 ID を照合し、同期キーとページ ID の一意性を維持する。作成予約を POST 前に保存し、成否が不明な予約を後続の取得で照合する。排他には対象ごとの `run.lock` を使う。
- Notion の通常のリトライ、`Retry-After`、`public_api_request_blocked`、固定送信先と書き込み許可の検査を維持する。大学通信の保護は [大学向け通信ポリシー](WEB-NETWORK-SECURITY.md)、操作・復旧条件は [CLI の説明](../README.md#notion単発cli) と [Notion 同期の復旧手順](NOTION-SYNC-PHASE-3C.md#障害からの復旧) を参照する。

## 既知課題

- Notion の通常の成功応答では、小分けに本文が届き続ける場合、リクエストタイムアウトは本文全体の総期限にならない。500 ms 設定・100 ms ごとに送る合成応答で、3 回の読み取りが分岐元と L1 の双方で約 6.2 秒かかった。429 の遮断理由を読む本文には既存の総期限がある。
- timeout・5xx などで作成が `unknown` になり、後の読み取りでも対応するページを確認できない場合は、取得元が `reconciliation_required` で保留される。作成予約を手動解消する CLI は未実装。明示的な 429・遮断で作成予約を解除した場合も、次回の作成前に同期キーを再照合する。
- L3-W-R1 の Windows 環境では Edge 158.0.4370.45 が一時プロファイルでの起動直後に終了コード 0 で閉じた。整理前の合成試験と、ドライバーを使わない単独のヘッドレス起動でも再現した。原因は未特定。この環境での Edge 全工程の再検証が残っている。

## L1 の検証

- 通常版と全機能版で `cargo test --locked --offline`、テスト一覧、`cargo clippy --locked --offline --all-targets -- -D warnings` を確認する。全機能版では `--all-features` を加える。
- macOS の一時ディレクトリはシンボリックリンクを含まない実パスを使用する。lib の並列試験には引き続き `test_spawn_gate.rs` を使う。実 API・資格情報を使う試験は既定の実行から除外する。
- Node は 78 件成功・Chrome の任意試験 1 件 skipped、Python は 8 件成功。L1 時点の application・macOS bridge・Web server・Tauri の各 manifest は同じ macOS で `cargo check --locked --offline --all-targets --all-features` に成功。Windows と Linux の実機検証は未実施。
- 前後の試験一覧、実行ログ、依存グラフ、タイムアウトの再現、照合用の SHA-256 は作業ツリーの `.verification/l1/` に保全した。

## L2 の検証

- Node の WebClass 試験は 2 件成功・任意の Chrome 試験 1 件 skipped。Python の運用ランナー試験は 8 件成功。macOS のシェルスクリプトと plist の構文を確認した。
- 既存の Notion CLI のヘルプは L1 と一致した。AMNS v1 の異種 DB 拒否試験には一時 SQLite の合成 DB を用いた。旧課題 DB を介した認証・通信試験は、取得 API の試験へ移した。通常版・全機能版の試験一覧、分類、ログ、依存グラフは `.verification/l2/` に保全した。

## macOS の検証

macOS 26.6.2・Rust 1.97.1・既定並列。Rust は各段階・各構成で失敗 0、ignored 4。以下は L3-W-R1 の共通ローダー変更前の結果。

| 段階 | 通常版の成功 | 全機能版の成功 | 追跡ファイル | Cargo.lock |
| --- | ---: | ---: | ---: | ---: |
| 整理前 `6551e2e` | 1,058 | 1,129 | 507 | 5 |
| L1 `ffd5462` | 574 | 618 | 320 | 5 |
| L2 | 418 | 462 | 144 | 1 |

- L3-W-R1 では macOS のプロセスグループと保持プロファイルのロック FD 継承を維持し、EOF とシグナルの監視を共通ローダーに移した。変更後の macOS 実機は未検証。通常版・全機能版の Rust 試験と両構成の Clippy、Node 既定試験、`ASSIGNMENT_MANAGER_TEST_CHROME=1 node --test tests/webclass_edge.test.mjs` を実行する。合成の `production_driver_starts_from_the_pipe_with_a_synthetic_config` と `chrome_driver_cleans_up_when_the_cli_disconnects` を個別に実行する。標準入力の転送停止が起動期限で打ち切られること、起動後の認証・取得の期限、CLI 切断・異常終了後の一時プロファイル削除と保持ロックの解放を確認する。

## Windows の検証

- L3 は Windows 11 25H2 x64（26200.9974）、`x86_64-pc-windows-msvc`、Rust 1.97.1、既定並列（16 論理プロセッサ）で通常版 411 件、全機能版 461 件が成功。各構成で失敗 0、ignored 1。両構成の Clippy・CLI ビルド、fmt、diff check が成功した。macOS L2 との差は OS・機能条件で説明できる。
- L3 で Moodle の VPN 経路と TLS・CRL 証跡不足の拒否、取得失敗の分類、Windows 資格情報の合成名前空間・WebClass 専用プロファイルと診断を確認した。旧設定、授業対応、固定同期キー、計画ハッシュ、AMNS v1 の読み込み、`init-state` と `status`、読み取り前後の DB 不変を `6551e2e` と照合した。同じ合成入力の再適用は作成 0・更新 0。別プロセス排他、強制終了後の解放、作成予約の照合と重複防止も合成試験で確認した。記録は `.verification/l3-windows/`。
- L3-W-R1 は任意試験の `spawn ENAMETOOLONG` と製品側の Windows エラー 206 を共通の短い ESM ローダーで解消した。親は製品に組み込んだドライバーを専用 stdin パイプの先頭フレームで送り、ローダーはメモリ上の ESM として読み込む。ドライバーは `node:` 組み込みモジュールを参照する。親は `ready` を受け取ってから既存の設定・授業選択を送り、既存形式の応答を読む。転送と `ready` の待ち時間は 10 秒の起動期限で打ち切り、子を回収する。起動後の認証・取得のタイムアウトは従来どおり。既存の Job Object のハンドル解放と、保持プロセスの強制終了の両方で合成の親子プロセスを回収できた。
- L3-W-R1 の同じ Windows 環境で、Rust 通常版 411 件・全機能版 461 件成功、各失敗 0・ignored 2。既存の CRL 試験に加え、Node.js とループバックを必要とする新規の製品起動試験を任意とした。既存試験の `ignored` 指定は変更していない。新規試験は個別実行で成功し、起動、stdin を読まない子の打ち切り、転送途中の子プロセス終了、一時プロファイル削除を確認した。両構成の Clippy、fmt、diff check も成功。
- Node 24.12.0 の既定試験は 3 件成功・任意 Edge 1 件 skip。設定と授業選択が連続して届く場合、EOF と途中フレーム、失敗時にソースをログへ出さないことを合成試験で確認した。任意 Edge 実行は 3 件成功・ブラウザー起動時の 1 件失敗。Windows 上の Chrome 158.0.8127.107 を使った隔離比較では 4 件成功し、授業別取得、ヘッドレス再利用、認証失効・再認証、ブラウザーと子 Node.js の終了まで確認した。記録は `.verification/l3-w-r1/` と `.verification/l3-w-r1-final/`。
- Python ランナーと LaunchAgent は macOS 運用向け。macOS の L2 試験は 8 件成功。Windows の Python 3.14.4 では `fcntl` の import で discovery が失敗し、8 ケースはプラットフォーム対象外。Windows 対応は追加していない。

## Ubuntu への引き継ぎ

- Linux 向けの資格情報ストアと状態パスを設計する。現状の非 macOS のパス解決は `LOCALAPPDATA` を使い、Windows・macOS 以外の資格情報アクセスは `unavailable` を返す。
- VPN 経路・DNS・TLS と、WebClass のブラウザー認証・セッション再利用を検証する。プロセス終了後のロック解放、作成予約の永続化と照合、再起動後の重複防止を、同一対象・同一 AMNS v1 の一時 DB と合成サーバーで確認する。
