# Integration Engine に向けた設計知見

## 調査基準

- 2026-12-03（JST）、`toppoun/assignment-manager` の `feature/notion-sync`。開始時の HEAD は [6551e2eb1f68d6a259d837e2c1b039442190ef13](https://github.com/toppoun/assignment-manager/commit/6551e2eb1f68d6a259d837e2c1b039442190ef13)。指定ブランチの取得直後は追跡先と一致し、作業ツリーはクリーンだった。比較時の `main` は `a9fa429`。分岐以後は104コミット。
- [HANDOFF](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/HANDOFF.md) の冒頭に記載された `d706e86` は以前の製品基準。今回の現行実装は 5E-5A〜5E-5D の変更を含む HEAD のソースで確認した。Windows の最終ログは macOS 向け試験ハーネス修正 `9b37ed3` より前の測定。macOS の最終ログは同修正後で、実施済み・レビュー待ちと記録されている。
- 正式仕様は [Todoist CLI](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/TODOIST-SYNC-CLI.md)、[完了同期](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/TODOIST-COMPLETION-SYNC.md)、[状態復旧](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/TODOIST-STATE-RECOVERY.md)、[現行 README](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/README.md) と最終フェーズの合意記録を参照する。古いフェーズの記述には当時のハッシュ版や未実装案が残る。現行は計画ハッシュ `todoist-integrated-v7`、通常承認 `integrated-sync-v5`、復旧承認 `integrated-sync-v2`、Todoist StateStore v2。
- ルート manifest は Rust 2024／MSRV 1.89、blocking の reqwest、serde、chrono、bundled SQLite（rusqlite）、合成 HTTPS の機能フラグを持つ。application、web-server、macOS bridge、Tauri は独立 manifest。既存 Web 経路は大学同期のループバック PoC。別 manifest のロックファイル追従が必要になった履歴がある（`209f6d2`）。 [ルート](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/Cargo.toml) · [application](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/crates/application/Cargo.toml) · [web-server](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/crates/web-server/Cargo.toml) · [macOS bridge](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/crates/macos-bridge/Cargo.toml) · [Tauri](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src-tauri/Cargo.toml)
- 検証欄の「合成」「実環境記録」「実測」は既存試験と保存済みの記録を指す。今回の確認は静的なコード・履歴・集計表の照合。アプリや回帰試験、実同期の再実行はしていない。既存ファイルの参照は上記 HEAD に固定した。
- 追跡済みソースに加え、利用者が提示した未コミット資料5本（以下 W1〜W5）と [2026-12-03 の方針メモ](https://app.notion.com/p/42b859347e848164b870c9358ae3b6eb) を確認した。添付の原文は作業ツリーに置いていない。W2 の §1 は assignment-manager で合意済みの方針、W1 と W2 の詳細、W3〜W5 は未検証の調査・設計候補。全て integration-engine では採否未決定。W1 の公式文書調査は添付時点の記録として扱う。
- W1 `WEBHOOK-RESEARCH.md`（Provider 契約と性能試算）、W2 `EVENT-DRIVEN-SYNC-PROPOSAL.md`（第2版・構成と工程）、W3 `SYNC-REQUEST-DESIGN.md`（要求 DB とスケジューラー）、W4 `UNATTENDED-SYNC-DESIGN.md`（無人承認・累積上限・期限）、W5 `WEBHOOK-DEPLOYMENT-DESIGN.md`（公開・VPN・試験計画）。GitHub への適用は比較用の候補で、GitHub の配送・認可・API 制限は本資料からは確定できない。

### 再利用と導入時期の読み方

| 再利用 | 意味 | 導入時期 | 意味 |
| --- | --- | --- | --- |
| A | コードをほぼそのまま再利用 | 読み取りMVP | 初期の読み取りから必要 |
| B | 依存を一部変更して再利用 | 書き込み前 | 初回の外部書き込みまでに必要 |
| C | 設計・アルゴリズムを参照 | 自動実行前 | 無人・定期実行を始めるまでに必要 |
| D | 新規設計 | 規模拡大時 | 規模、負荷、要件に応じて導入 |
| E | 今回は不要 | 現時点不要 | MVP の範囲外 |
| F | 将来必要になった時点で検討 | | |

各項目の分類は候補。A は対象サービス・言語・実行方式が合うことが前提で、リポジトリ間のコード転用条件も別途確認する。判断事項は [設計論点](INTEGRATION-ENGINE-DESIGN-QUESTIONS.md) につながる。

## A. 外部API通信

### A-01 サービス別クライアントと読み書きの境界

**候補 C ／ 読み取りMVP**

- **問題・背景**　同じ POST が読み取りにも変更にも使われ、HTTP メソッドだけで書き込みの可否を判定できない。
- **現行フロー・実装**　Notion は固定 origin と `Notion-Version: 2026-03-11` を設定し、`permits_read` で GET と data source query の POST を許可する。書き込みは型付きの要求を対象・経路と照合する。Todoist は REST と Sync の `/api/v1` 経路を使い、アカウント照会の POST と変更コマンドの POST をメソッドで区別する。固定ホスト、HTTPS、redirect と自動リトライの無効化をクライアント生成時に設定する。 [NotionClient](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/notion/client.rs) · [TodoistClient](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist/client.rs) · [SyncCommand](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist/sync.rs)
- **利点・欠点**　サービス仕様と許可境界が追いやすい。一方、生成コードや送信時メトリクスが重複し、Notion の試験・初回・定期書き込みは別ポリシーの分岐を持つ。
- **代替案・失う保証**　汎用 JSON クライアントにパスとメソッドを渡す方式は実装が短い。呼出側が許可を保証できない場合、同じクライアントから任意パスを叩くのを送信点で防げなくなる。
- **適用条件・検証**　Notion／Todoist の本番クライアントは実装済み。固定 origin・読み書き・合成経路は HTTP テストに根拠がある。ここに記載した版は既存コードが使う契約。
- **適用可能性・判断**　origin・タイムアウト・メトリクスは共有候補。GitHub を含む各サービスの API 版、型、操作単位の許可はアダプターに持たせる選択肢がある。組み込むサービスごとに公開する読み取り操作と書き込み権限を決める。

### A-02 接続の本人性と認証情報

**候補 D ／ 読み取りMVP**

- **問題・背景**　設定に書いた接続先と、トークンで実際に認証された主体がずれると、別アカウントのデータを閲覧・更新できてしまう。
- **現行フロー・実装**　JSON 設定には対象 ID とポリシーを置き、CLI の資格情報は OS ストアに置く。Notion の Reader Bot と完了 Writer Bot を照合し、Todoist のアカウント・プロジェクトを観測する。Bearer ヘッダーを機密扱いにし、診断を分類値に絞る。大学向け Web PoC には利用者・用途を暗号化レコードに束縛した `WebVault` が別にある。 [CLI credentials](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/cli/credentials.rs) · [Settings](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/cli/todoist/settings.rs) · [WebVault](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/crates/web-server/src/vault.rs)
- **利点・欠点**　権限と対象を分け、失効・入れ替えを検知しやすい。macOS Keychain／Windows Credential Manager は既存 CLI の前提で、サーバーの接続登録・更新・失効フローは持たない。
- **代替案・失う保証**　初期は単一利用者のトークン参照と読み取り権限に絞れる。利用者別の保存・更新・監査を省けば、複数接続の分離や無人更新は保証できない。
- **適用条件・検証**　現行 CLI のローカル資格情報経路、Reader／Writer の不足・不一致検査、Web Vault の合成検証がある。Ubuntu での運用と新規サービスの認証は未検証。
- **適用可能性・判断**　秘密参照と接続 ID を分ける契約を参考にする。単一利用者か、OAuth 等の接続フローをいつ扱うか、失効と権限変更を何で検出するかを決める。

### A-03 型付きページングと観測の完全性

**候補 B ／ 読み取りMVP**

- **問題・背景**　途中まで取得した一覧や重複したページを完全な一覧として扱うと、欠落を削除と誤認する。
- **現行フロー・実装**　Notion の `paginate` は `has_more`・カーソルの整合、反復、`request_status`、件数上限を確認。課題スナップショットは schema、プロパティ ID、親、Relation を検証する。Todoist は `ActivePage`／`CompletedPage` に復号し、カーソル・ID・対象・対象期間を検査。Sync API は `SyncResponse` で UUID 別の結果・作成 ID を照合する。 [Notion paginate](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/notion/reader.rs) · [Notion snapshot](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/notion/snapshot.rs) · [Todoist client](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist/client.rs) · [Sync response](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist/sync.rs)
- **利点・欠点**　不完全な観測での書き込みを防ぐ。全件を一括保持する用途ではメモリと時間が上限に達し、表示側も同じ契約では一部だけ先に返せない。ページング中の更新による不整合窓は残る。
- **代替案・失う保証**　表示はカーソル付き部分応答と完全性表示を使える。その値だけで削除・不在判定をすると全件の裏付けを失う。
- **適用条件・検証**　Notion の不完全な一覧、Todoist の重複カーソル・履歴期間・型異常を合成試験で扱う。 [Notion snapshot tests](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/notion/http_tests/snapshot.rs) · [Todoist completed tests](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist/tests/completed.rs)
- **適用可能性・判断**　同一サービスの復号・検証は抽出候補。GitHub は実際のページ継続手段と API ごとの範囲を別に定義する。表示 API のページと書き込み判断の完全範囲を決める。

### A-04 タイムアウト・再試行・429の分類

**候補 C ／ 読み取りMVP**

- **問題・背景**　再試行の増幅や長い待機が周期を埋め、変更要求の通信断では適用有無も不明になる。
- **現行フロー・実装**　Notion は接続最大4秒・要求12秒・読み取り最大3試行、通常350ms間隔。再試行は `Retry-After` を下限とし、60秒超は打ち切る。遮断理由 `public_api_request_blocked` は通常の429と分ける。Todoist は接続4秒・要求15秒・読み取り予算30秒・最大3試行、再試行の待ち上限5秒。429 のヘッダーとエラー本文の待ち指示を統合する。変更送信は一度で、結果不明からの再送は復旧経路（D-04）。 [NotionClient](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/notion/client.rs) · [TodoistClient](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist/client.rs) · [429の仕様](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/TODOIST-SYNC-CLI.md#%E6%B5%81%E9%87%8F%E5%88%B6%E9%99%90%E3%81%A8%E9%81%AE%E6%96%AD)
- **利点・欠点**　通信断・認証・不完全応答・一時制限・遮断を分けられる。通常同期の要求別上限を重ねても、通常実行全体の期限とプロセス間の待機は得られない。
- **代替案・失う保証**　短いタイムアウトと読み取り再試行0回でも送信量を制限できる。一過性の失敗も即座に次周期へ繰り越すことになる。
- **適用条件・検証**　429、過大な待ち指示、ヘッダー遅延、成功・失敗本文の分割、本文途中切断の合成試験・測定がある。 [5E-5B](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/benchmarks/5e-5b/README.md) · [Windows 期限マトリクス](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/benchmarks/5e-5e/windows/deadline-matrix.txt)
- **適用可能性・判断**　再試行可否・送信済み可能性・次回最短時刻を上位に伝える。HTTP の具体的な回数や待ち時間は接続するサービスと MVP の応答期限から決める。

### A-05 共通送信点の RequestGate

**候補 C ／ 規模拡大時**

- **問題・背景**　ページ、再試行、祖先読み取りを別々に数えると、処理全体の実際の通信量を制御できない。
- **現行フロー・実装**　全件確認がサービスごとの `RequestGate` を `GateSlot` に一時装着し、`admit` が送信試行、間隔、残り時間を管理する。期限・予算・回復しなかった429で停止する。`RateLimitRecord` は上位への報告用で、別実行の受付を制御しない。 [RequestGate](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/request_gate.rs) · [observe_bounded](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/integrated/execution/full_observation.rs)
- **利点・欠点**　最終送信点で再試行も数え、要求タイムアウトを残り時間内に縮める。現行は直列の Capture に適した装着方式。 `pace` と計数が別ロックで、同時に `admit` する場合の厳密な間隔・上限は保証できない。共有クライアントへ複数 run の gate を重ねる設計にも追加の束縛が必要。
- **代替案・失う保証**　単一ワーカーで送信回数だけを数えると単純になる。間隔と絶対期限の制御を省くと、短時間集中や遅い本文で実行枠を使い切る。
- **適用条件・検証**　送信経路、ページ、再試行、待機中の期限、未送信の分類を合成試験が確認。負荷の並行入場とプロセス間の永続待機は対象外。 [send_path_tests](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/request_gate/send_path_tests.rs) · [limit_tests](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/request_gate/limit_tests.rs)
- **適用可能性・判断**　SLA を持つ read 全体の予算は共通化候補。更新要求の受付と API 送信の受付を分け、複数接続の担当単位と並行性は F-05 と合わせて決める。

## B. データモデル

### B-01 外部ID・接続・範囲の束縛

**候補 C ／ 読み取りMVP**

- **問題・背景**　同じ表示名、ID 表記のゆれ、プロジェクト移動、複数アカウントで照合を誤る。
- **現行フロー・実装**　`SyncTarget` は Notion data source ID・Todoist account ID・project ID。認証主体および読み取った scope と状態DBを照合する。LMS は `ExternalRecordKey`／`SyncKey` と取得元・スコープを使う。Notion UUID は正規化し、他サービスの ID はそのサービスの規則を適用する。 [SyncTarget](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/mod.rs) · [plan_sync](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/plan.rs) · [Notion sync key](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/notion/mod.rs) · [ExternalRecordKey](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/import.rs) · [LMS observations](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/observation.rs)
- **利点・欠点**　表示名に依存しない。固定三つ組は任意ページ、複数 workspace、GitHub のリポジトリ／Issue／PR といった範囲を汎用に表せない。
- **代替案・失う保証**　単一接続を設定に固定し外部 ID だけを永続化できる。接続変更や複数化の際、既存データの由来を確認できない。
- **適用条件・検証**　対象違い、重複所有、移動を計画・DB 検証で扱う。Todoist のプロジェクト移動は 5D の実環境 dry-run 記録あり。 [5D](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/TODOIST-OWNERSHIP-VERIFICATION.md)
- **適用可能性・判断**　GitHub を含め各サービスの資源種別と外部 ID を保持し、接続・可視範囲のキーを別途定義する。ID の安定性、リポジトリ改名・移動、接続切替をどう扱うか決める。

### B-02 サービス固有型と日付・時刻

**候補 A ／ 読み取りMVP**

- **問題・背景**　日付だけの期限、UTC で比較する瞬間、タイムゾーンを持たない時刻を同じ値にすると期限がずれる。
- **現行フロー・実装**　ドメインの `Deadline::{DateOnly, DateTime}` と Todoist の `DueDate::{DateOnly, Fixed, Floating}` を保持する。計画は固定期限を UTC へ変換し、floating は保留する。繰り返しは別の属性。Web DTO は表示向けに変換する。 [Deadline](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/domain.rs) · [Todoist due](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist/model.rs) · [due_change](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/plan.rs) · [Web DTO](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/crates/web-server/src/dto.rs)
- **利点・欠点**　日付が日付のまま往復する。共通型を広げるとアダプターの表現と UI 用の表示変換も増える。
- **代替案・失う保証**　文字列として表示だけ行う方式は読み取り MVP で成立する。期限で横断ソート・比較・書き込みするコードから日付の意味が見えなくなる。
- **適用条件・検証**　Rust を選び日付／固定時刻を公開するなら、`Deadline` と単体試験は小さく独立している。floating・繰り返しの更新制限は Todoist 側に残す。
- **適用可能性・判断**　カレンダー日と瞬間の型を流用候補とする。GitHub の作成・更新時刻とタスクの期限を公開 API にどう表すか、表示側のタイムゾーンを決める。

### B-03 未設定・空・取得失敗・未観測

**候補 C ／ 読み取りMVP**

- **問題・背景**　「空だった」「途中で失敗」「まだ読んでいない」「既知の対象外」は次に取れる行動が異なる。
- **現行フロー・実装**　`Read<T>` は Complete／Incomplete／Failed。完全な一覧内で不在なら `Complete(None)`。個別では Conflict／OutOfScope／Dormant 等も区別。 `ManagedFields.due` の外側 None は未追跡、内側 None は確定した期限なし。 `DueChange` は不変更・クリア・設定を表す。 [completion observation](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/completion/observation.rs) · [ManagedFields](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/mod.rs) · [Sync wire](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist/sync.rs)
- **利点・欠点**　通信障害や未観測がクリア・削除・完了に化けない。モデル全体に状態の組合せを持たせると、表示だけの用途では変換が多くなる。
- **代替案・失う保証**　表示では `data` と `observed_at` と取得結果を別にし、各フィールドの観測理由は書き込み用途に絞る。理由を公開しない UI では、空の理由の細部を説明できない。
- **適用条件・検証**　不在・矛盾・失敗は完了観測の単体および HTTP ケース、LMS の `candidates=null` と0は定期同期のケースにある。 [completion tests](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/completion/tests.rs) · [Notion recurring](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/notion/apply/recurring.rs)
- **適用可能性・判断**　容量のある観測型は用途ごとに定義し、異なる接続の DTO を一つの nullable な型に押し込めない。古い値を返せる条件と、削除・未観測をどこまで外部公開するか決める。

### B-04 マッピングの型とプロパティID

**候補 C ／ 書き込み前**

- **問題・背景**　同じ概念でも Notion の選択肢 ID、Todoist の優先度・ラベル、GitHub の種別とラベルは別の契約を持つ。
- **現行フロー・実装**　Notion の property・option ID を設定とスキーマで確認し、`MappingSettings` から優先度、期限、件名、授業ラベル、説明リンクを変換。長さ・重複・未解決 Relation は型や保留理由にする。 [AssignmentReadProperties](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/notion/snapshot.rs) · [mapping](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/mapping.rs) · [MappingSettings](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/mod.rs)
- **利点・欠点**　プロパティ名の表示変更に強く、変換の検証を一箇所に置ける。授業名の接頭辞やラベルは既存の表示・運用に強く依存する。
- **代替案・失う保証**　初回連携は利用者が選んだ作成先へタイトル・元リンクだけ送る。優先度・期日・ラベルの自動変換と、ルール変更時の再計算は後段になる。
- **適用条件・検証**　マッピング、未定義 priority、タイトル長やリンクの曖昧さは合成試験あり。5D の実環境ではタイトル単独更新と説明・ラベルの保持が確認されている。 [metadata tests](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/tests.rs) · [5D](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/TODOIST-OWNERSHIP-VERIFICATION.md)
- **適用可能性・判断**　変換を接続先の操作と切り離し、規則の版を管理する。手動選択した資源だけを対象にするか、更新時も変換を継続適用するか決める。

## C. サービス間同期

### C-01 観測・純粋な計画・適用の分離

**候補 C ／ 書き込み前**

- **問題・背景**　ネットワーク取得の途中で更新を始めると、利用者が差分や保留を確認できず、部分取得で判断が変わる。
- **現行フロー・実装**　観測→`plan_sync`／`plan_completion`／`plan_integrated`→プレビュー→適用。実行は Recovery、LocalState、NewWrites、Unchanged に分かれ、基準更新・ラベル所有権の処理後や延期が残った場合は再プレビュー。観測と永続化の分離は LMS でも先に行った（`f87df60`）。 [metadata plan](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/plan.rs) · [completion plan](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/completion/plan.rs) · [integrated execution](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/integrated/execution.rs)
- **利点・欠点**　同じ入力から決定的に試験でき、変更ゼロの dry-run を提供できる。現行には LMS と Todoist、メタデータ単独と統合適用の呼び分けがある。
- **代替案・失う保証**　人が選んだ資源を1件読む→正規化→Todoist 作成案を表示する1規則から始める。全件に対する安全上限や異種操作の優先順までは提供しない。
- **適用条件・検証**　純粋な計画の単体、通常／全機能の回帰、合成 HTTP 経由の dry-run 書き込み0と反復適用が記録されている。
- **適用可能性・判断**　Notion ページ／GitHub Issue・PR を入力とした同じプレビュー契約に応用できる。ルールの実行単位・予定を利用者へ見せる範囲・再プレビューの契機を決める。

### C-02 確定した所有フィールドの三者比較

**候補 B ／ 書き込み前**

- **問題・背景**　同期先を人が補足・編集した後、機械が全項目を書き戻すと手作業を消す。
- **現行フロー・実装**　`compare` は新しい希望値・現在値・前回確認値を比較する。希望値と同じなら変更なし。異なり現在値が基準と一致するときだけ更新し、基準なしや手動変更を保留する。説明は確認済み1行だけ、ラベルは管理集合だけを追跡。管理ラベルの手動削除は所有権を局所的に取り消し、授業が残っていれば次の計画で付け直し得る。 [compare／plan_update](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/plan.rs) · [label_change／description_change](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/mapping.rs) · [5D](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/TODOIST-OWNERSHIP-VERIFICATION.md)
- **利点・欠点**　手動の説明・ラベルを保護し、項目単位で保留理由を返せる。所有権を構造化できないフィールドには精密な比較と基準保存が必要。
- **代替案・失う保証**　初期は作成後に一切更新しない、またはタイトルなど1フィールドだけ所有する。連携元の更新追従やラベル付け直しは範囲外となる。
- **適用条件・検証**　実環境で手動項目の保護を確認。ラベルの取り消し・付け直しを適用して所有が変わる経路は合成試験。同期先の API が全リスト置換を要求する場合も手動要素を保持できる変換が必要。 [label_ownership_tests](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/integrated/execution/label_ownership_tests.rs)
- **適用可能性・判断**　三者比較の関数とテストを抽出できる。操作ごとに誰がどのフィールドを所有し、手動編集後に再取得・保留・所有解除のどれを使うか決める。

### C-03 明示的な紐付けと重複防止

**候補 C ／ 書き込み前**

- **問題・背景**　同名・同期限・同じ元リンクがある手動作成物を採用すると、利用者の管理物を上書きする。
- **現行フロー・実装**　Todoist の `bindings` が Notion ページと Todoist タスクを一対一に束縛し、作成結果の読み戻し後に確定する。未解決意図があれば追加作成を保留。既存 binding が現在の一覧に見えない場合も再作成を推測しない。LMS → Notion は取得元を含む同期キーと Notion 側プロパティを使う。 [plan_sync](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/plan.rs) · [schema](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/state/schema.sql) · [Notion plan](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/notion/plan.rs)
- **利点・欠点**　手動データと紐付けを区別し、消失・移動でも元の紐付けを追跡できる。DB を失うと同じ規則の一部を再構築できず、外部の表示リンクだけでは所有権を復元できない。
- **代替案・失う保証**　元リンクを検索して重複の候補を利用者に提示する。自動的な採用を避ける場合、候補解決に操作が必要。明示の連携が常に1回限りでも送信結果不明の保全は必要。
- **適用条件・検証**　5D の実環境で同名・同リンクの手動タスクの非採用と移動時の保留を確認。紐付け済みの完全削除を伴う実試験は未実施。 [5D](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/TODOIST-OWNERSHIP-VERIFICATION.md)
- **適用可能性・判断**　`ルール × 元資源 × 連携先範囲` を一意候補として比べる。同一 PR を2人／2プロジェクトが連携する場合の重複の定義と、既存タスクを手動で採用できるか決める。

### C-04 計画ハッシュと書き込み前の再照合

**候補 C ／ 書き込み前**

- **問題・背景**　プレビュー後に対象・方針・対応関係が変わる。また同一 apply の先行書き込みでリモート状態も変化する。
- **現行フロー・実装**　`IntegratedPlanHash` が観測・対象主体・ポリシー・選択結果等を束縛。 `apply_reviewed_at` は Writer lock 内で再計画・照合し、最初の書き込み直前もハッシュ比較。以後は `verify_remaining` が未処理の計画、隔離、上限、active ID と適用済みの期待状態を照合。Notion 向け LMS は別の `PlanHash`（`v1-`）、定期 apply で期待値を指定できる。 [Todoist preview](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/integrated/execution/preview.rs) · [apply_writes](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/integrated/execution.rs) · [Notion PlanHash](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/notion/apply/recurring/plan_hash.rs)
- **利点・欠点**　確認後の差し替えや実行途中の予期しない変化を拒否する。広い比較範囲は読み取りを増やし、照合と送信の間のリモート編集までは排除できない。
- **代替案・失う保証**　作成1件の対象・入力・設定版と期限付き実行権を照合し、対象だけ再取得する。全件に依存する容量・所有や複数操作の相互作用は別途検査が必要。サーバー側条件付き更新は API が実際に対応する場合に比較する。
- **適用条件・検証**　外部変更、古い承認・ハッシュ、途中停止の合成試験あり（`8f699c2`）。 [external_change_tests](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/integrated/execution/external_change_tests.rs)
- **適用可能性・判断**　最初の手動連携で厳密に束縛すべき情報と、再取得条件・許容する競合窓を決める。現行ハッシュの版・形式は移植必須ではない。

### C-05 完了状態の三者比較とサービス固有の証拠

**候補 F ／ 現時点不要**

- **問題・背景**　完了一覧は履歴で、現在の完了・移動・削除・再開とは意味が異なる。Todoist の完了は子孫に影響することがある。
- **現行フロー・実装**　Notion は設定済み status option を照合し、別 Writer が対象ページの status のみ変更。Todoist は完全な active list と同一対象の個別 GET、checked、completed_at、階層・セクションを照合。`plan_completion` は両側の現在値と共通基準から完了／基準更新／保留を選ぶ。片側だけの再開、未確認の階層・繰り返しは保留。履歴は補助証拠。 [Notion writer](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/notion/completion_writer.rs) · [Todoist observation](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/completion/observation.rs) · [completion plan](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/completion/plan.rs)
- **利点・欠点**　肯定的証拠で完了し、欠落・矛盾・親子の不明点を切り分ける。完了の意味と許可は連携の組ごとに変わり、個別観測・再照合の負荷が大きい。
- **代替案・失う保証**　各サービスの状態を表示し、Todoist へ登録後は元サービスで更新しない。一方の完了で自動的にもう一方を閉じる動作は提供されない。
- **適用条件・検証**　既存実環境では両方向で独立タスク1件ずつ、片側再開の保留、両側再開のローカル基準更新を確認。階層ありの通常 CLI 実書き込みと障害復旧はこの実測範囲外。 [完了同期 §17](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/TODOIST-COMPLETION-SYNC.md)
- **適用可能性・判断**　GitHub PR の merged／closed や Issue の closed を Todoist の完了へ写す方針は別途必要。片方向の通知か状態同期か、再開・履歴・サブタスクの期待を決めてから扱う。

### C-06 LMS 固有の取り込みと対応表

**候補 E ／ 現時点不要**

- **問題・背景**　大学側の授業を既存 Notion 授業に紐付け、Moodle と WebClass の取得失敗・学期違いを保護する必要があった。
- **現行フロー・実装**　Moodle の ICS UID・カテゴリと WebClass の group ID・学期を取得。 `course_rules` はスコープと外部 ID、期間、一意の Relation を確認。定期 apply は取得元ごとに部分成功を扱い、手動課題、状態、メモ、提出 URL を保護し、既存の更新はタイトル・期限に制限。SSO、Chrome／Edge、VPN・TLS／CRL 等は大学側の取得事情。 [course_rules](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/notion/course_rules.rs) · [recurring](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/notion/apply/recurring.rs) · [大学通信](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/WEB-NETWORK-SECURITY.md)
- **利点・欠点**　名前推定で別授業へ結び付けない。Notion の授業 DB、学期・対応表、大学の認証・接続条件が要件を増やす。
- **代替案・失う保証**　利用者が選んだページ／PR／Issue を一件ずつ登録し、LMS との接続を対象外にする。大学課題を自動で授業に配置する保証を引き継がない。
- **適用条件・検証**　取得分離と合成試験、既存運用の LMS→Notion が根拠。WebClass の実アカウント自動取得の条件と Ubuntu での VPN は別の運用判断。 [Phase 4A](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/NOTION-SYNC-PHASE-4A.md) · [LaunchAgent](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/MOODLE-RECURRING-LAUNCHAGENT.md)
- **適用可能性・判断**　対応表の考え方は別サービスの明示マッピングで参照できる。初期の接続対象、LMS を将来別アダプターで扱うかを決める。

## D. 永続化・安全性・復旧

### D-01 StateStore と永続状態の不変条件

**候補 C ／ 書き込み前**

- **問題・背景**　課題本体、確定済みの紐付け、前回基準、回復前の操作を同じ意味で扱うと、再起動や移行で境界を失う。
- **現行フロー・実装**　`StateStore` は対象別 SQLite、v2 を明示移行し、対象情報・一対一 binding・基準・変更意図を保持する。v2 は completion 用テーブルを追加、UUID・未解決のページ単位一意制約・横断 trigger を適用。rollback journal は DELETE、writer は `synchronous=FULL`、busy timeout 2秒、preview は読み取り専用。LMS 用 SQLite v3 と Notion LMS 書き込み用状態 DB はそれぞれ別。 [StateStore](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/state.rs) · [schema v1](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/state/schema.sql) · [schema v2](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/state/schema_v2.sql) · [LMS SQLite](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/persistence.rs)
- **利点・欠点**　DB 制約で異なる種類の保留意図による二重処理を抑止。別テーブルの規則は明確だが、共通制約・照会・遷移に重複がある。
- **代替案・失う保証**　単一操作種別の小さなスキーマから始め、将来の異種意図用の索引を後から追加する。二種類以上を並行追加する時点で横断排他を実装する必要がある。
- **適用条件・検証**　スキーマ v1→v2、対象不一致、未解決操作の再オープン、並列・クラッシュは合成検証あり。 [state tests](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/state/tests.rs) · [migration CLI](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/cli/todoist/tests/loopback/migration.rs)
- **適用可能性・判断**　外部書き込みの事実と捨てられるキャッシュの保持条件を別に決める。DB を同居させる場合も消去・復元・所有権の単位を決める。

### D-02 Writer lock と短いトランザクション

**候補 B ／ 書き込み前**

- **問題・背景**　複数プロセスが同じ対象を適用・復旧・復元すると、DB トランザクションだけでは通信中の並行実行を防げない。
- **現行フロー・実装**　`open_writer` の前に安定したロックファイルを排他取得し、適用・復旧・承認・復元を同一対象で直列化。SQLite の観測／更新トランザクションと、ネットワーク操作を保護する OS ロックの範囲は異なる。preview は Writer lock を作らず、復元の保護が必要な場合は読み取り側も照合。 [StateStore](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/state.rs) · [restore](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/state/restore.rs) · [contention tests](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/cli/todoist/tests/loopback/contention.rs)
- **利点・欠点**　クラッシュ時に OS が解放し、通常の読み取りと適用を分けられる。ロックは同一ホスト・同一パスの契約。別コピーや別ホストには効かず、長い通信の間は同対象を占有する。
- **代替案・失う保証**　常駐ワーカーを唯一の書き込み入口にできるなら作業キューで直列化できる。バイパス可能な管理 CLI や孤立した子が残る場合はプロセス外の排他を別に検証する必要がある。
- **適用条件・検証**　macOS／Windows の別プロセス試験あり。macOS のテストでは spawn〜exec 間の FD 継承で一時ロックが延命し、テストの spawn gate／範囲排他で対処した。実バイナリ同士の apply/recover 競合全パターン・Ubuntu は記録上未検証。 [HANDOFF](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/HANDOFF.md) · [復旧 §5C](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/TODOIST-STATE-RECOVERY.md)
- **適用可能性・判断**　単一ホストを初期条件にするか、同一資源を複数ルールが書く場合に何をロックするかを決める。OS ロック実装を転用するなら配布先の検証が必要。

### D-03 意図・UUID・元ペイロードの保全

**候補 C ／ 書き込み前**

- **問題・背景**　要求送信とローカル記録を原子的に確定できず、応答消失から新規操作を作り直すと二重適用になる。
- **現行フロー・実装**　`prepare`／`prepare_completion` で UUID・元のコマンド／操作・事前証拠等を固定し、送信前に `may_have_sent` を COMMIT。結果を `failed`（確定拒否）、`unknown`、`remote_succeeded` 等に記録し、証拠が揃って `confirmed`。Todoist 作成は temp ID と返却されたタスク ID を照合する。 [intent.rs](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/state/intent.rs) · [completion state](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/state/completion.rs) · [sync commands](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist/sync.rs)
- **利点・欠点**　プロセスの記憶や HTTP 終了コードが消えても元の論理操作を保持できる。送信直前クラッシュでは「本当に送信前」と断定できず、保守的な未確定が残り得る。
- **代替案・失う保証**　送信前に一意キーのみ保存し、結果不明では自動再送せず手動確認にする。後から同一ペイロードで復旧する保証は失う。
- **適用条件・検証**　子プロセス強制終了、応答消失、SQLite COMMIT 失敗、hot journal 等の合成試験がある。 [crash tests](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/integrated/execution/crash_tests.rs)
- **適用可能性・判断**　作成1件から送信前の durable intent を検討する。ペイロードの機密性・保存期間、相手の冪等キーが使えない操作の状態モデルを決める。

### D-04 読み戻し・再送と未解決の隔離

**候補 C ／ 書き込み前**

- **問題・背景**　応答消失や状態不整合を成功・未適用のどちらかに決め打ちすると、上書きや重複が起きる。全体を止め続けると独立した作業にも影響する。
- **現行フロー・実装**　成功受領済み、初回送信可能、再送可能を現在の観測と保存済み意図で判断。Todoist は初回送信可能時刻から厳密に13日未満・同 UUID・同じ内容と証拠を要求し、完了再送に要る独立証拠は通常 CLI から供給しない。Notion の結果不明な完了 PATCH は同一対象の読み戻しで判定し、自動再送経路を持たない。429 の変更送信は Todoist が結果不明、Notion 完了の通常429は拒否、遮断理由付きは結果不明。LMS の Notion 書き込みには別の仕様がある。復旧候補は読み戻し→初回送信→再送の順に1件。復旧不可時はページ・階層・作成影響を隔離し、独立と証明できる操作だけを扱う。 [recheck](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/recovery.rs) · [Todoist completion](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/completion/todoist_apply.rs) · [Notion completion](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/completion/notion_apply.rs) · [isolate](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/integrated/execution/isolation.rs)
- **利点・欠点**　確証のある復旧と無関係な作業の継続を両立する。階層や作成による衝突を評価するほど判定と再照合は複雑になる。
- **代替案・失う保証**　未解決があれば同一連携だけを止め、読取を維持し人が復旧する。適用の進行性と、未解決を避けながら同一対象内で継続する機能は後段になる。
- **適用条件・検証**　復旧候補と背景上限の分離（`691d2cb`）、未解決の隔離（`bee05f2`）、障害時の二重適用0は合成で確認。実環境の回復試験や他社 API の再送契約は別。 [状態復旧](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/TODOIST-STATE-RECOVERY.md) · [障害測定](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/benchmarks/5e-5e/windows/README.md#5-5e-3-%E3%81%AE%E9%9A%9C%E5%AE%B3%E3%82%B7%E3%83%8A%E3%83%AA%E3%82%AA-%E5%AE%9F%E6%B8%AC)
- **適用可能性・判断**　最初の書き込みで確認できる readback キーと保留単位を決める。13日は Todoist の既存ポリシーで、他サービスへ転用しない。

### D-05 バックアップと復元の停止境界

**候補 C ／ 書き込み前**

- **問題・背景**　ローカル DB を過去に戻しても外部の変更は残る。古い承認や紐付けで再開すると同じ操作を再度行う危険がある。
- **現行フロー・実装**　`begin_restore` が Writer lock 下で停止マーカーを作り、元 DB を保全、承認を失効。バックアップの対象・スキーマ・ジャーナル副ファイル等を検査し、staging から置換。 `cancel_restore` で元へ戻す場合にも文脈を更新して古い承認を使わせない。 [RestoreGuard](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/state/restore.rs) · [手順と制約](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/TODOIST-STATE-RECOVERY.md)
- **利点・欠点**　中断した復元と旧 DB の再利用を区別し、取り消し手順が追える。OS ごとの atomic move／ディレクトリ同期と復元前後の観測が必要。
- **代替案・失う保証**　初期はサービスを停止し、一貫したバックアップだけを採取。復元時は読み取りモードで照合・再承認する運用に限定。組み込みの中断復帰やワンコマンドの取り消しは提供されない。
- **適用条件・検証**　停止・取り消し・途中強制終了は合成。物理電源断と Windows の書き抜き・共有違反の一部、Ubuntu 固有経路は未確認。 [restore tests](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/integrated/execution/crash_tests/restore_tests.rs) · [HANDOFF](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/HANDOFF.md)
- **適用可能性・判断**　最低限の停止→観測→再承認は初回書き込み前に決める。自動処理が入る場合は要求 DB・台帳を含め、どこまで同時に復元するかを F-07 と合わせて決める。

### D-06 方向別承認と実行の束縛

**候補 C ／ 書き込み前**

- **問題・背景**　同期の要求権限、対象への通常書き込み、結果不明の復旧で必要な権限が異なる。
- **現行フロー・実装**　Todoist の通常3範囲（metadata、両方向の完了）と復旧3範囲を承認。対象、主体、方向、設定、上限、ポリシー版、正規化された DB 文脈を束縛し、Writer lock 下で確認。有効化・失効も同じ排他を通す。LMS の定期書き込み承認は別経路。 [ApprovalScope](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/integrated.rs) · [CLI approval](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/cli/todoist/approval.rs) · [Notion recurring approval](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/notion/apply/recurring.rs)
- **利点・欠点**　新旧の設定や復旧を取り違えにくい。対象が少なく手動操作に限る間は、永続承認と計画承認を別々に管理する操作が増える。
- **代替案・失う保証**　作成1件の短時間・一回限りの決裁だけを使う。繰り返し自動適用や永続許可は提供しない。接続の API スコープによる制限は引き続き必要。
- **適用条件・検証**　承認失効と競合は合成。両完了方向の承認なし停止と承認後の各1件の適用は既存の実環境記録。 [外部変更試験](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/integrated/execution/external_change_tests.rs) · [完了同期](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/TODOIST-COMPLETION-SYNC.md)
- **適用可能性・判断**　最初の連携の通常操作と手動復旧の許可主体、期限、設定変更・再接続で失効する条件を決める。

### D-07 安全上限・処理予算・累積上限の分離

**候補 C ／ 書き込み前**

- **問題・背景**　候補の異常増加、1回の負荷、複数回の合計で許容する変更件数は別の制約。
- **現行フロー・実装**　全候補に種類別安全上限・容量を適用してから、新規書き込み段階で `ProcessingBudget` による一部選択。 `RunLatch` が選択集合を固定し、延期分は再プレビュー。復旧では選択1件の送信可否、ローカル段階ではラベル取り消しの件数を別に判定。累積上限は W4 の提案で、現行は1段階／1回の上限。 [budget](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/integrated/budget.rs) · [CLI 安全上限と処理予算](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/TODOIST-SYNC-CLI.md#%E5%AE%89%E5%85%A8%E4%B8%8A%E9%99%90%E3%81%A8%E5%87%A6%E7%90%86%E4%BA%88%E7%AE%97)
- **利点・欠点**　処理予算で異常な計画を細分化して通す事故を防げる。延期・再計画で総通信は増え得る。1回の上限だけでは連続起動の合計を制限できない。
- **代替案・失う保証**　初回は1件手動、複数候補なら失敗とする。大量変更を少しずつ進める処理予算や無人の累積枠は提供されない。
- **適用条件・検証**　Windows/macOS の合成で超過時書き込み0、予算超過0、選択外・二重適用0。件数比較と具体的な選択対象の単体検証を併用。累積予約は未実装。 [5E-5C](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/benchmarks/5e-5c/README.md) · [budget_tests](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/integrated/execution/bench/budget_tests.rs)
- **適用可能性・判断**　手動書き込み用の異常上限から始める場合、種類・対象範囲・バッチ数を決める。連続無人実行の会計は F-07。

## E. 性能

### E-01 Capture 内での観測共有

**候補 C ／ 読み取りMVP**

- **問題・背景**　同じタスクが自身の行と別の行の祖先に現れ、両方で取得すれば通信と観測時刻のばらつきが増える。
- **現行フロー・実装**　`Capture::read` が同一対象のローカル状態・主体・一覧を読み、先行計画で個別観測を決める。Capture 内の `observations` にタスク ID 別の結果・時刻を置き、成功・失敗を本人と祖先で共有する。次の Capture は新しく観測する。 [Capture](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/integrated/execution/preview.rs) · [MetadataObservation](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/apply.rs)
- **利点・欠点**　同一 run のある時点の観測を同じ計画に使える。複数 HTTP リクエスト間のリモートスナップショットまでは保証しない。Capture 間・プロセス再起動間の再利用はない。
- **代替案・失う保証**　アダプター呼出側で一度だけ取得し、結果の参照を複数の評価へ渡す。同じ資源を複数箇所から動的に要求する場合は中央の重複排除が要る。
- **適用条件・検証**　祖先の重複送信削減は完了同期の最終レビュー記録にあり、現在のコードが明示的にメモ化している。 [完了同期 §17](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/TODOIST-COMPLETION-SYNC.md)
- **適用可能性・判断**　複数ウィジェットと read job で共有できる接続・範囲・パラメータ・可視性の一致条件を決める。書き込み用の fresh capture と表示用の永続キャッシュは F-02。

### E-02 Dormant で確定済みの個別取得を省略

**候補 F ／ 規模拡大時**

- **問題・背景**　完了済み K 件を毎回個別に問い合わせると、無変更でも Todoist の要求が K に比例する。
- **現行フロー・実装**　`evaluate_dormancy` は完全な一覧と先行計画を使う。対象の完了基準・Notion 完了 option が一致し、active・親の参照・移動・更新候補等の証拠がない紐付けを Dormant にする。完了候補、未解決意図、全件確認、同一 apply で休止無効を固定した場合には使わない。 `Dormant` は未観測の分類。 [dormancy](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/integrated/dormancy.rs) · [RunLatch](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/integrated/execution.rs)
- **利点・欠点**　Windows の完了1,000件・無変更で Todoist 1,003→3要求。休止中の移動・削除・別プロジェクトでの再開等は通常の再照合だけでは見えない場合がある。W2 は日次検査、限定イベントから全件検査、対象だけ再観測を比較。
- **代替案・失う保証**　規模が小さければ毎回必要対象を読む。完全性を優先するぶん、長期運用で休止による通信削減は得られない。イベント限定観測なら別に対象・ハッシュ・全件照合の設計が必要。
- **適用条件・検証**　Windows 5E-5A／5E-5E、macOS 通常48条件の要求数比較に根拠がある。GitHub 資源や別ルールの終端状態へ適用するには、その状態が戻る条件の確認が必要。 [5E-5A](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/benchmarks/5e-5a/README.md) · [macOS](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/benchmarks/5e-5e/macos/README.md)
- **適用可能性・判断**　完了同期を導入し、無変更時の個別 GET が主要費用になった時点で評価する。未観測を許せる期間と、異常の検出経路を決める。

### E-03 予算付きの読み取り専用全件確認

**候補 C ／ 規模拡大時**

- **問題・背景**　通常運用では省略する個別観測を監査したいが、監査が無制限に API を占有しては困る。
- **現行フロー・実装**　`observe_full` は対象の全紐付けを読み取り専用で確認し、未読・失敗・範囲外・矛盾等を分類。既定は期限3,600秒、Todoist 200ms・10,000要求、Notion 1,000要求（クライアントの350ms間隔）。ゲート期限はローカルの事前読み取り後から。ハッシュや適用はなく、途中から再開せず、次の通常 Capture は結果を記憶しない。 [full_observation](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/integrated/execution/full_observation.rs) · [CLI](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/TODOIST-SYNC-CLI.md)
- **利点・欠点**　休止中の異常を検出し、監査を通常書き込みと隔離する。大規模では間隔だけでも長く、`incomplete` を成功に含めると運用上の盲点になる。
- **代替案・失う保証**　管理者が任意の資源だけ確認する方式は安い。全体の未観測・取りこぼしを定期的に確かめる保証を失う。
- **適用条件・検証**　合成で書き込み0・Writer lock なし・DB／承認不変、予算・期限・429 の分類を確認。期限1.2秒のマトリクス60ケース＋待機4ケース。大規模の実サービス時間は未測定。 [Windows](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/benchmarks/5e-5e/windows/README.md) · [macOS](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/benchmarks/5e-5e/macos/README.md)
- **適用可能性・判断**　表示キャッシュの全件再構築、同期対象の監査、個別の障害調査は別用途。定期完全確認を必要とするのはどの範囲か、完了と異常対応を分けるか決める。

### E-04 反復照合の計測と差分取得の前提

**候補 C ／ 読み取りMVP（要求計測）**

- **問題・背景**　所要時間だけでは、要求回数、通知頻度、リトライ、ローカル計算のどれが律速か分からない。
- **現行フロー・実装**　`Capture` の反復、Notion query、Todoist の個別 GET をベンチで別々に計数。休止無効で完了済み K 件の個別 GET を1 Capture に O(K)、書き込み W 件の apply は複数 Capture で O(W×K) になり得る。作成後の基準確認を含む fixture は W＋2 Capture。 [apply_writes](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/integrated/execution.rs) · [Windows §10](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/benchmarks/5e-5e/windows/README.md#10-%E6%AE%8B%E3%82%8B%E3%83%9C%E3%83%88%E3%83%AB%E3%83%8D%E3%83%83%E3%82%AF)
- **利点・欠点**　削減した経路と残る費用を区別できる。合成の経過時間は実通信を表さず、通知導入は起動回数を減らしても1回の Capture の費用を直接は下げない。
- **代替案・失う保証**　受信による dirty フラグ＋限定再取得は初期の表示に使える。差分を同期の証拠にする場合、欠落、再構築、移動・権限喪失などの完全性の実証が別に必要。W1 は Todoist の `sync_token` と Notion の時刻フィルターを比較し、等価性を未確認とした。
- **適用条件・検証**　Windows 146段階の Todoist 合計 110,086→17,095、Notion 2,664→2,664。5,000件では Notion 55要求が残る。Windows の 100ms 往復・完了100件の休止あり dry-run は 10.96→0.92秒。1,000件・100/300ms の高遅延試算は導出で、一部代表の50msは実測。 [比較CSV](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/benchmarks/5e-5e/windows/perf-compare.csv) · [遅延CSV](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/benchmarks/5e-5e/windows/latency-compare.csv)
- **適用可能性・判断**　読み取りMVPから操作別・接続別の要求数、ページ数、重複取得数と鮮度を測る。増分の対象は表示用から試せる。全件／部分取得を同期に流用する条件は実測と契約で決める。

## F. 実行管理・データ提供

### F-01 外部 HTTP API とプロセス内 single-flight

**候補 B ／ 読み取りMVP**

- **問題・背景**　複数タブや二重クリックが取得を重ね、HTTP 切断でサーバー側の処理まで失うと、状態を問い合わせられない。
- **現行フロー・実装**　大学向け Web PoC は Axum のルート／DTO と application への窓口を分ける。 `WebSyncCoordinator::start` は認証済み利用者・冪等キー・受付容量を検査、稼働中なら現在の run に合流。 `tokio::spawn` がサーバー所有で実行し、`status`／`run` で参照する。 `SyncWorker` もプロセス内排他を保持する。履歴とキーはメモリ。 [router](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/crates/web-server/src/routes.rs) · [coordinator](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/crates/web-server/src/web_sync.rs) · [application worker](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/crates/application/src/sync_worker.rs)
- **利点・欠点**　クライアントと実行の寿命を分け、同じ更新をまとめられる。稼働中に受けた新しい変更を再起動後に追うことは保証しない。現在の Web 実行ファイルはローカル PoC。
- **代替案・失う保証**　小規模の画面は GET と明示更新だけで始められる。更新が応答期限を超えれば、run ID 付き非同期の進捗・再問い合わせの契約が必要になる。
- **適用条件・検証**　切断、キーの寿命、同時受付、設定変更との排他、drain は合成試験あり。接続先 SaaS や公開環境の本番検証ではない。 [sync HTTP tests](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/crates/web-server/tests/sync_http.rs) · [Web-4A](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/PHASE-WEB-4A.md)
- **適用可能性・判断**　HTTP DTO、安定した診断、取得の single-flight の実装例。初期 API のアクセス主体、鮮度の返却、更新要求に run ID が必要かを決める。

### F-02 表示用キャッシュと書き込みに使う観測

**候補 D ／ 読み取りMVP**

- **問題・背景**　ダッシュボードの複数画面と同期ルールは同じ API データを必要とする。表示用の古い値で外部を書き換えると整合性を失う。
- **現行フロー・実装**　現行の共有範囲は Capture 内の観測（E-01）。既存 Web GET は LMS アプリのローカル課題像を返し、Todoist StateStore は所有・復旧用。複数 SaaS の表示用キャッシュを永続提供する構成は未実装。
- **利点・欠点**　既存の観測は source／target と取得時点が明確。プロセス間で再利用できず、ダッシュボードの表示要求を同期頻度から分離できない。
- **代替案・失う保証**　単一利用者、1接続ならメモリで TTL 付き・手動更新。再起動後の即時表示やオフライン表示は維持できない。永続キャッシュでは認可変更時の消去とスキーマ更新の負担が増える。
- **適用条件・検証**　既存では [snapshot reader](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/notion/snapshot.rs)、[Web DTO](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/crates/web-server/src/dto.rs)、[Capture](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/integrated/execution/preview.rs) が参照点。キャッシュの鮮度・アクセス分離・永続運用は新規の検証が必要。
- **適用可能性・判断**　外部取得のクライアント・接続 ID・要求制御・変換は共有候補。表示側は観測時刻／不完全／stale を返し、適用側は新鮮さ・範囲・証拠の条件を持つ。MVP で必要な保存期間、古い値の表示可否、再接続時の失効を決める。

### F-03 Webhook 署名・接続照合・重複と ACK

**候補 D ／ 自動実行前（Webhook 採用時）**

- **問題・背景**　配送の遅延・重複・順不同・欠落を許容し、偽の接続や通知から任意の処理を起動できないようにする。
- **現行フロー・実装**　現行ブランチには受信実装なし。W1 §1–3／W5 §2 の候補は body・時間・接続の上限→raw body HMAC→設定済み主体の照合→重複キーと要求を COMMIT→成功応答。Notion は検証 token と hex 署名、購読とイベント UUID。初回の未署名 token 受領は管理作業。Todoist はアプリ秘密と Base64 署名、OAuth 認可で配送を有効化し、Delivery ID と署名済み本文の鍵付きダイジェストを候補にする。Delivery ID ヘッダーは本文署名の外。Todoist の ACK は資料上 HTTP 200。
- **利点・欠点**　署名は本文の由来と完全性を検証し、管理者が設定した接続から現在状態を再取得できる。通知本文だけで移動元・権限喪失・最新値・自分の書き込みを網羅できない。本文を保存しない場合、詳細な配送履歴を再解析しづらい。
- **代替案・失う保証**　ポーリングのみは公開受信と鍵管理を省ける。通知を受けて早めに観測する機能がなくなる。受理前に応答する方式は COMMIT 失敗で配送の再試行を失う。
- **適用条件・検証**　添付の公開仕様調査と未実装案。Notion の購読版・別 Bot の配送、Todoist の最小 scope と個人トークン更新の配送、遅延・再送・移動・繰り返しは実測なし。GitHub は独自に署名・配送キー・アプリ／アカウントの対応を調査する。
- **適用可能性・判断**　プロバイダーごとの署名・本人性検証と共通の dirty 受付を分ける。イベント選別、重複保持期限、予約・再試行時に残す証跡を決める。W5 の body 128KiB、保持72時間等は試験候補。

### F-04 永続要求、世代、デバウンスと補助ポーリング

**候補 C ／ 自動実行前（再起動後も要求を継続する場合）**

- **問題・背景**　既存の「実行中の run に合流」だけでは、観測後に届いた変更がその run で消化されたように見える。
- **現行フロー・実装**　現行は F-01 のメモリ内 single-flight。W2 §2–4／W3 §1–6 は受付キーと世代加算を同じ SQLite トランザクションに置く。対象×normal/full lane で `requested ≥ observed ≥ completed`。開始時に世代と run／worker epoch を固定し、新着は次の窓へ。完全な観測で observed、未適用・延期・結果不明まで収束して completed。full は完全な確認を記録し、異常対応を別に扱う。
- **利点・欠点**　COMMIT 後 ACK 前の重複、古い worker の報告、新着を安全に扱える。承認待ち・部分適用・常時 Held と締切を加えるほど運用と DB 状態が増える。
- **代替案・失う保証**　表示の更新だけなら永続 dirty または最新 requested/observed の2値と、プロセス内 single-flight でも成立する。書き込み候補の収束、操作履歴、受けたイベントごとの追跡は別に足す必要がある。
- **適用条件・検証**　W3 の COMMIT/ACK・古い worker・子プロセス孤立・時計異常・full の飢餓等は試験計画。末尾30秒・最大120秒（W2 の暫定集約15–60秒とは指標が異なる）、補助1時間・全件日次は assignment-manager の候補値。
- **適用可能性・判断**　起動時に未完了世代と状態を再確認し、停止中の欠落は補助ポーリングで現時点へ収束させる設計を比較する。投入キー、処理済みの意味、normal/full の必要性、追加要求の公平性を決める。

### F-05 スケジューラー、実行間429、再起動時の待機

**候補 D ／ 自動実行前**

- **問題・背景**　繰り返し起動や再起動でサービス指定の待ちを忘れると、別ルールや手動起動も含めて API を連打し得る。
- **現行フロー・実装**　LMS 向け LaunchAgent／Python runner は毎時の起動、`flock`、ダイジェスト固定 CLI、設定のスナップショット、ログ・通知を実装。CLI の `rate_limits` は報告値。W3 §4／W4 §4 は、サービス・スコープ別に最長の `not_before` と残り時間を永続化し、単調時計と UTC、boot ID、起動時の子回収を組み合わせる。通常実行全体の期限や送信予算も提案の段階。
- **利点・欠点**　リトライ枠を実行に閉じ込め、同じ接続を複数ルールが共有する構成でも待機を守れる。保守的にアカウント／workspace 全体を止めれば、無関係の表示も古くなる可能性がある。
- **代替案・失う保証**　単一プロセスの読み取りならメモリの短い待機から始められる。再起動や別プロセスで待機を継続する保証は持たない。単純な外側 timeout では書き込みの成否を確定できない。
- **適用条件・検証**　ランナーと CLI の診断は別々に合成検証。実際の LaunchAgent／通知やランナーの Notion 遮断分類は 5E-5E-3 で未検証。W3/W4 の永続 cooldown、SIGTERM 協調停止、Ubuntu の cgroup 監督は未実装案。 [Runner](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/scripts/run-recurring-sync.py) · [LaunchAgent](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/MOODLE-RECURRING-LAUNCHAGENT.md) · [macOS §10](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/benchmarks/5e-5e/macos/README.md#10-macos-%E5%B0%82%E7%94%A8%E3%81%AE-lms-%E5%90%8C%E6%9C%9Fpython-%E3%83%A9%E3%83%B3%E3%83%8A%E3%83%BC%E5%AE%9F%E6%B8%AC)
- **適用可能性・判断**　最初は同一接続の API 要求を測り、429 を表示契約に含める。自動化前にサービス枠の単位、長い cooldown の扱い、時計不明時の停止、手動でも守る下限を決める。

### F-06 公開経路と受信／実行の権限分離

**候補 D ／ 自動実行前（外部公開時）**

- **問題・背景**　公開受信器に API トークン、管理入口、状態DBの変更権があると、受信処理の不具合の影響が書き込みまで及ぶ。
- **現行フロー・実装**　現行の Web はループバック PoC。W2 §2／W5 §1–3 は専用 hostname の固定 POST → 名前付き Cloudflare Tunnel → 署名検証だけの受信器 → 受付専用 IPC → 管理ワーカーを候補とする。受信・管理に別 socket／OS 主体を割り当て、受信器は検証鍵と受付権のみ。OAuth 交換、管理 API、書き込み権、LMS/VPN は別。ブラウザー向け challenge や任意認証ヘッダーは配送と互換性を確認する。
- **利点・欠点**　ルーターのポート開放なしに公開経路の影響を限定できる。Tunnel 自体は自宅停止中の通知を永続保持せず、外部からの配送と VPN 中の到達性は環境に依存する。
- **代替案・失う保証**　ポーリングのみなら公開不要。外部永続キューや VPS で受理を保持すれば停止中を補えるが、費用、保持期限、二段階 ACK が増える。直接ポート開放では到達性・TLS・FW の管理が自宅側に増える。
- **適用条件・検証**　Tunnel とドメインの採用方針は assignment-manager で合意済み。設定、契約、公開、配信試験、Ubuntu/VPN 共存は未実施。W5 §4 に合成→専用アカウント→読み取り運用の試験案がある。
- **適用可能性・判断**　ダッシュボード向け API と公開 Webhook は公開面を別に見積もる。停止中に中間イベントを保持する必要、外部保存の費用、私設 API と公開受信の認証境界を決める。

### F-07 無人適用の承認と累積会計

**候補 D ／ 自動実行前（無人書き込みを始める段階）**

- **問題・背景**　方向別許可と1回上限を持っていても、無人で連続起動すれば複数回で大量に変更できる。現行の `--apply` は復旧段階にも進み得る。
- **現行フロー・実装**　D-06/D-07 までは実装済み。W4 §1–5 は方向別許可＋失効・期限付き無人方針＋世代・計画に束縛した単回許可を Writer lock 内で確認し、通常専用入口で復旧・不明・隔離を拒否する。対象・種別の累積台帳に予約し、intent と台帳を送信前に耐久化。確定、未実行の証拠あり、不明を区別し、不明は枠を解放しない。復旧の同じ UUID は元の論理操作と関連づける。
- **利点・欠点**　Webhook の受理から無人書き込み権限が生じず、利用者の許容範囲を複数 run で守れる。要求DBと StateStore を分ける案にはロック順、DB 間の破断、復元時の台帳巻き戻りの検証が増える。
- **代替案・失う保証**　読み取りだけ無人で、各適用と復旧は人が承認する。完全な無人運用は提供しない。スケジューラーだけに累積上限を持たせる場合、管理外 CLI や直接 API 操作の分は会計できない。
- **適用条件・検証**　W4 の二重計上、予約先行解放、失効、復元、期限後の証拠保全は試験計画。既存の意図・復旧試験や期限マトリクスは部品の根拠であり、累積の検証結果はない。
- **適用可能性・判断**　読み取り→人が確認した作成→限定無人の順を候補にする。通常・手動・復旧を同じ上限に入れる範囲、時間枠、保留・時計異常・復元時の解除権限を決める。

## G. テスト

### G-01 純粋ロジックと状態遷移の単体試験

**候補 A ／ 読み取りMVP**

- **問題・背景**　ネットワークと時刻込みでしか判断を試せないと、欠落・矛盾・同じ値・手動変更の境界条件を網羅しにくい。
- **現行フロー・実装**　変換、計画、Dormant、予算の選択、日付型は型付き合成入力から決定的にテスト。設定・schema の構成差は専用 fixture を使う。 [Todoist plan tests](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/tests.rs) · [Dormancy tests](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/integrated/dormancy_tests.rs) · [domain](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/domain.rs)
- **利点・欠点**　小さい入力で失敗理由が追いやすい。HTTP デコードや実際の永続化の失敗点は別の層で試す必要がある。
- **代替案・失う保証**　少数の E2E だけでも入口の確認はできる。型・状態の組合せを障害と独立に特定する粒度を失う。
- **適用条件・検証**　日付型等の小さな表形式ケースはほぼ流用可。完了階層・LMS 対応表・方向別承認の fixture は対象モデルに依存する。
- **適用可能性・判断**　最初の接続で、空・失敗・権限・部分・古いキャッシュを出力でどう区別するか決め、入出力を据えてから試験を書く。

### G-02 合成HTTP・認証分離・CLI契約

**候補 B ／ 読み取りMVP**

- **問題・背景**　単体試験だけでは見落とすページの欠落、本文分割、読取経路からの送信違反、CLI と上位の JSON 契約を試したい。
- **現行フロー・実装**　ループバック限定のクライアントと合成 HTTP/HTTPS を使い、実際の要求の method、path、応答・ページを記録。CLI は終了コード・JSON・stderr・一時 DB の不変を検査。Node は WebClass のブラウザー経路、Python は macOS ランナーを別契約として試す。 [synthetic university](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/synthetic_university.rs) · [Notion HTTP tests](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/notion/http_tests.rs) · [CLI tests](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/tests/cli.rs) · [runner tests](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/tests/test_recurring_runner.py)
- **利点・欠点**　実認証なしにレート・失敗・権限の境界を繰り返し試せる。ベンダーの実 API と環境の変化は別検証が必要。大学 SSO の合成器は初期 SaaS アダプターの用途と異なる。
- **代替案・失う保証**　HTTP レイヤーの trait モックは高速。ヘッダーやネットワークによるキャンセル・本文上限・実際の送信回数の証明は弱い。
- **適用条件・検証**　既存の通常版／全機能版に加え Web 側の別 manifest に個別試験がある。W3 の CLI 出力検証と W5 の署名 fixture は将来の追加候補。
- **適用可能性・判断**　固定ループバック、記録した要求列、合成時刻、一時パスを基盤候補とする。HTTP API で提供するなら CLI バイナリの直接コピーより API 契約の同等試験を置く。

### G-03 故障注入・異常終了・排他

**候補 B ／ 書き込み前**

- **問題・背景**　切断・クラッシュ直前後は例外を返すだけの単体試験では再現できず、コミット済み効果を失敗に数え得る。
- **現行フロー・実装**　子プロセスの `process_checkpoint`、一時 DB、合成サーバーを使い、送信前後、応答消失、SQLite COMMIT 失敗、hot journal、復元途中、別プロセス排他を検査。試行された要求と実際の適用を分けて数える。 [process_checkpoint](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/process_checkpoint.rs) · [sqlite_faults](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/integrated/execution/crash_tests/sqlite_faults.rs) · [journal CLI](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/cli/todoist/tests/journal.rs)
- **利点・欠点**　プロセスを作り直しても意図・ロック・基準が期待どおりであることを確認できる。同期点や既存 DB schema に強く依存する部分と、OS 差のあるハーネスを保守する必要がある。
- **代替案・失う保証**　状態遷移のテストに加え、送信前・適用後応答消失の2境界から始める。物理電源断、複数プロセスの相互作用、記録前後の様々な事例は別の検証になる。
- **適用条件・検証**　Windows/macOS の合成回帰とクロスプロセス試験がある。W3/W4 の受付 ACK、累積予約、子孫回収と復元は将来追加の試験。Ubuntu 本機・物理電源断は未確認。
- **適用可能性・判断**　強制終了と通信を観測できる技法は再利用し、checkpoint 名・DB 作成・復旧画面は新規契約に合わせる。最初の書き込み前に故障境界を決める。

### G-04 性能ベンチ、要求数とOS差

**候補 B ／ 規模拡大時**

- **問題・背景**　未到達の障害を成功と数えたり、異なるハーネスや OS の経過時間を比較すると安全性と改善効果を誤解する。
- **現行フロー・実装**　ベンチの合成サーバーで条件と周期ごとの要求数、再試行、到達・適用・二重適用、最終 DB、p50/p95 を記録。通常 `base` と、休止で注入先が飛ばされる場合に実際の障害到達を確認する `observed` を分ける。変更前後の同じマシンでの測定と、OS 間の件数比較を併用。 [bench](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/integrated/execution/bench.rs) · [faults](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/src/todoist_sync/integrated/execution/bench/faults.rs) · [5E-3](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/benchmarks/5e-3/README.md)
- **利点・欠点**　性能差と、機能の挙動が変化した箇所を分けて読める。時間は電源・負荷、ネットワークの遅延モデル、fixture 構成に依存する。
- **代替案・失う保証**　初期は代表数件の固定要求数と障害到達だけを検査する。規模曲線、繰り返しの分散、OS 間の比較は後から必要になる。
- **適用条件・検証**　Windows の通常1,050／全機能1,127、各 ignored 1。macOS の通常1,058／全機能1,129、各 ignored 4。どちらも失敗0の既存記録。macOS は通常48条件の要求数比較と、完了100件の障害118行が Windows と一致。macOS は1,000件の障害・予算や高遅延を未測定。Ubuntu は 5E-5E-4 未実施。 [Windows](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/benchmarks/5e-5e/windows/README.md) · [macOS](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/benchmarks/5e-5e/macos/README.md) · [次の OS](https://github.com/toppoun/assignment-manager/blob/6551e2eb1f68d6a259d837e2c1b039442190ef13/docs/benchmarks/5e-5e/NEXT-PLATFORMS.md)
- **適用可能性・判断**　要求数と正しさの検査は初期から、ストレス・遅延・回復時間のベンチは必要になった規模で実施する候補。配布先の OS、平常・上限・障害条件を先に決める。

## 履歴から分かる複雑さと改善余地

| 起源 | 履歴・根拠 | 新規開発に持ち込む判断材料 |
| --- | --- | --- |
| 問題そのもの | `d6206c0`→`fbb4151`。永続意図を置いても送信前後、COMMIT 失敗、hot journal、読み取り専用の入口に個別の境界が必要になった。 `6cd9a74` で未解決の調査と受領済みの読戻しを追加。 | 外部書き込みとローカル記録の間にある故障を初回の作成1件から実例で考える。D-03/D-04 |
| 問題そのもの＋規模 | `691d2cb` で背景の通常上限が復旧を阻害する問題を分離し、`bee05f2` で未解決周辺を隔離。`d706e86` はバックアップ復元の停止・取消を追加。 | 初期は対象単位停止でも成立する。復旧と通常を別の処理単位にし、独立作業を進める必要が出た時点で隔離を細かくする。D-04/D-05 |
| 大学固有 | `9766563`・`daa67b8` の Moodle TLS/CRL/VPN、`4be08dc`・`7612abc` の Edge/Chrome SSO、`7a4e18d` の授業対応。 | LMS を扱うときだけ取得側に隔離。SaaS の通常 API に学期・VPN・ブラウザー操作を通用させる理由はない。A-02/C-06 |
| 段階追加・互換性 | `d6206c0` のメタデータ意図に `75b3541` の完了意図を足し、`da4d021`／`e55a5bd` で統合。DB の trigger と承認形式・計画ハッシュ版の更新が必要になった。 `77709da` の Notion 定期同期にも別の計画ハッシュ。 | 操作を増やすなら重複防止・保留・承認の不変条件を先に列挙する。製品ごとの規則を共有型へまとめる判断は2つ目の具体的な用途を確認してから。C-01/C-04/D-01 |
| 段階追加・互換性 | `209f6d2` で application、macOS、Web、Tauri のロックファイルを追従。 `3454b33` でテストの spawn・ロック、`9b37ed3` で macOS の合成サーバーの socket エラーへ対応。 | 端末・サーバーの配布形態は最初に決め、複数 manifest や OS 共通の試験基盤は必要箇所だけ持つ。観測された失敗を OS の一般的な故障へ広げない。D-02/G-04 |
| 設計変更で削減できる可能性 | `79226d2`（Dormant）、`51cb6a2`（429）、`2b8407b`（予算）と、`b294349`（観測の矛盾診断）が同じ Capture／適用経路へ積み重なった。読み取り・判断・復旧・隔離の結合が `Capture::read` に見える。 | 1件手動作成を MVP にすると、全件の計画・完了階層・隔離・複数操作の直前全件 Capture を避けられる。対象確認と結果不明の保全を維持する。範囲縮小で削れる費用と、失う全体保証を比較する。C-04/E-04 |
| 設計変更で削減できる可能性 | `apply.rs` のメタデータ用実行と統合実行、両サービスの送信処理、2種類の意図の SQL に重なる部分がある。反面、LMS と Todoist で429や送信後の証拠が異なり、完了の方向でも再送契約が違う。 | 共通化は計測、要求期限、計画の比較、永続化すべき不変条件から検討。共通 CRUD や万能な同期計画にすると、失敗分類や証拠の違いが隠れやすい。A-01/A-04/D-01 |
| 規模の伸びと性能 | 5E-2 の再測定 r2→5E-3 の障害注入→5E-5E の比較。長期429では旧1,000件の3万要求は導出値、新9,119は回復後を含む実測で、429中は12要求。予算例では完了6件の総 Todoist 要求13,239→17,275、ピーク apply の両サービス要求12,464→8,280。 | 1回の負荷上限と日合計の通信を別指標にする。Webhook 後も休止無効・全件確認・適用が重なる場合の費用を含めて見積もる。D-07/E-04/F-04 |

## 実測と試算の境界

- W1 §6 の日量は既存 Windows の合成 fixture を起点にした算出。完了1,000件・通常の無変更照合で1回 Notion 15／Todoist 3要求とし、1時間ポーリング24回＋集約後の追加12回で 540／108要求/日。全件確認1回を同じ形状で 15／1,003 と見込むと、毎日行う日は 555／1,111。Webhooks の件数から直接算出した値でも、実サービスでの流量予測でもない。
- W1 は Notion の Connection・workspace・data source query の枠、Todoist の利用者ごとの partial/full Sync 枠を報告している。Todoist の REST と Sync の合計から Sync 枠の使用率は求められない。主体を確認する限定 `/sync` の分類や、配送自体が API 枠を使うかも W1 では未確認。Notion REST の `Notion-Version` と配送 JSON の `api_version` は別個に確認する。 [Notion の制限](https://developers.notion.com/reference/request-limits) · [Todoist の制限](https://developer.todoist.com/api/v1/request-limits.md)
- 未確認は、Ubuntu の既存回帰・ベンチ、Windows の同テスト名単位の OS 比較、実ストレージの電源断、実 API の性能と広い復旧ケース、Notion／Todoist の実 Webhook 配送と認可、GitHub 固有の契約、VPN／Tunnel の実運用。W3〜W5 の実装と試験は新プロジェクトでも未着手。

## 件数

| 領域 | 件数 | ID |
| --- | ---: | --- |
| 外部API通信 | 5 | A-01〜A-05 |
| データモデル | 4 | B-01〜B-04 |
| サービス間同期 | 6 | C-01〜C-06 |
| 永続化・安全性・復旧 | 7 | D-01〜D-07 |
| 性能 | 4 | E-01〜E-04 |
| 実行管理・データ提供 | 7 | F-01〜F-07 |
| テスト | 4 | G-01〜G-04 |
| 合計 | **37** | |

| 集計軸 | 内訳 |
| --- | --- |
| 再利用候補 | A 2件、B 7件、C 19件、D 6件、E 1件、F 2件 |
| 導入時期候補 | 読み取りMVP 13件、書き込み前 13件、自動実行前 5件、規模拡大時 4件、現時点不要 2件 |
