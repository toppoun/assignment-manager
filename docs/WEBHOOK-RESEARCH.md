# Notion・Todoist Webhook 技術調査

**未承認の調査文書**（2026-12-03、日本時間）。設計案は [イベント駆動型同期の提案](EVENT-DRIVEN-SYNC-PROPOSAL.md) を参照。調査基準は `feature/notion-sync`、`6551e2eb1f68d6a259d837e2c1b039442190ef13`、開始時の作業ツリーはクリーン。Windows・macOS は既存の性能記録を使用した。Ubuntu の 5E-5E-4 は未実施。公開の公式文書とリポジトリの追跡済み資料・実装を確認した。実配送・実 API・実アカウントでの確認は行っていない。

## 1. Notion

| 項目 | 公式文書で確認した内容と調査上の判断 |
| --- | --- |
| 登録・アカウント | Connection の所有者が Developer Portal の対象 Connection の **Webhooks** タブで購読を作成し、公開 SSL/HTTPS URL とイベント種別を登録する。Internal Connection で利用でき、公開 OAuth Connection の作成は不要。Internal は単一ワークスペースに属する。Free・Plus で新規 Connection を作成できるのはワークスペース所有者。 [登録と検証](https://developers.notion.com/reference/webhooks) · [Connection の作成・所有権](https://www.notion.com/help/create-integrations-with-the-notion-api) |
| 権限・認証 | Connection が共有された対象にアクセスできる範囲で届く。必要な課題・授業データソースと親データベースの共有を確認する。通常の API 再取得には Internal Connection の Bearer トークンと Read content が必要。イベントに応じた capability があり、例えばコメント系は Read comments を確認する。本件ではコメント系を購読する理由がない。対象の購読に Update content や Insert content が必要との記載は確認できなかった。 [Connection capabilities](https://developers.notion.com/reference/capabilities) · [共有と配送条件](https://developers.notion.com/reference/webhooks#troubleshooting-tips) |
| Reader・Completion Writer | 既存 Reader の購読を第一候補とする。追加の受信専用 Internal Connection を共有する案もある。受信プロセスが持つのは署名検証用の購読シークレット。同期実行側は既存 Reader・Completion Writer の主体確認と権限分離を維持する。Completion Writer には現行の対象・Status の制約を適用する。Reader のみを購読したときの別ボットによる更新の配送範囲は実環境未確認。 [同期 CLI](TODOIST-SYNC-CLI.md) · [Completion Writer](../src/notion/completion_writer.rs) |
| 初回検証・署名 | 登録時に 1 回限りの POST で `verification_token` が届く。管理者が受領した値をポータルの Verify に入力する。通常配送は `X-Notion-Signature` の `sha256=<hex>` を、当該 token を鍵とした raw body の HMAC-SHA256 と定数時間比較する。購読の再作成・ローテーション時は鍵を更新する。初回 POST は設定作業専用に扱う。 [検証・署名](https://developers.notion.com/reference/webhooks#step-2---verifying-the-subscription) |
| ペイロード・対象 | `id` はイベント UUID。`timestamp`、`workspace_id`、`subscription_id`、`integration_id`、`type`、`authors[]`、`attempt_number`、`entity`（種別・ID）、`api_version` を参照できる。種別別の `data` があり、`accessible_by` は公開連携向けの任意項目。ページイベントの `data.parent` は種別と版に依存し、例えばプロパティ更新は `data_source_id` を含み得る。対象ページ ID は `entity.id`。親の情報は配送時の範囲判定の補助に使える。移動元・現在の親・閲覧権限喪失まで完全に判定できる保証は確認できなかった。 [共通フィールド](https://developers.notion.com/reference/webhooks-events-delivery#event-properties) · [プロパティ更新](https://developers.notion.com/reference/webhooks/page-properties-updated) · [移動](https://developers.notion.com/reference/webhooks/page-moved) |
| 集約・遅延 | 多くは約 1 分以内、通常の目安は 5 分以内。集約は概ね対象エンティティ単位で約 1 分。作成は集約されず通常は数秒。プロパティ更新は保留中の変更がなければ初回を即時送信し、その後の約 1 分を集約する。削除と復元が近いと最終イベントのみ、または通知なしになり得る。複数ページを作る LMS バッチは別途集約する必要がある。 [配送と集約](https://developers.notion.com/reference/webhooks-events-delivery#event-delivery) |
| 順序・重複・停止 | 発生順と配送順は異なり得る。ACK が得られない場合、指数バックオフで最大 8 回再試行、最終は発生から約 24 時間と説明される。共通スキーマの `attempt_number` は 1〜8 とされるため、初回を含む総試行回数は運用の前提に置かない。同一イベント ID の再受領を許容する。購読停止・検証待ち・削除中は配送されず、再送期間経過後の再取得機能や停止中の履歴再生は確認できなかった。 [配送と再試行](https://developers.notion.com/reference/webhooks-events-delivery#delivery-retries) · [購読状態](https://developers.notion.com/reference/webhooks#troubleshooting-tips) |
| 変更主体 | `authors[]` に person と bot の ID があり、集約時は複数になり得る。`integration_id` は購読側の Connection を表す。同じ Connection 自身の API 更新、別の Internal Connection の更新、各書き込み形態に対する配信・抑止の保証は確認できなかった。 [共通フィールド](https://developers.notion.com/reference/webhooks-events-delivery#event-properties) |
| Free・制限 | 料金表の API 用 Webhooks と Internal Connection の説明から Free での利用を見込める。購読件数・配送量の数値上限、Free の実アカウントでの登録は未確認。ボタンの **Send webhook** は別機能で、有料プランに限る。複数メンバーの Free ワークスペースは 1,000 lifetime blocks の条件があり、対象 Internal Connection にも API の作成制限がかかる。単一メンバーはこの上限の対象外。 [料金表](https://www.notion.com/pricing) · [ボタンの webhook actions](https://www.notion.com/help/webhook-actions) · [Block 制限](https://developers.notion.com/reference/workspace-block-limits) |

### 購読候補と検出範囲

| 変更 | 購読候補・制約 |
| --- | --- |
| 課題の作成、プロパティ更新、ゴミ箱への移動、移動、復元 | `page.created`、`page.properties_updated`、`page.deleted`、`page.moved`、`page.undeleted`。完全削除や共有範囲外に移るすべてのケースでの配送は未確認。 |
| 状態・期限・優先度・授業 relation | 保存されたページプロパティの直接変更は `page.properties_updated` の対象。定義される `updated_properties` は変更プロパティの識別の手掛かりで、新旧値は API から取得する。数式・rollup・関連先の変更だけで課題側にも同じ通知が出る保証は未確認。 |
| 授業ページ・データソース・スキーマ | 授業ページもページ系イベントで検出する。授業名変更で影響する課題は Capture で再評価する。`data_source.content_updated`、`data_source.schema_updated`、`data_source.created`、`data_source.deleted`、`data_source.moved`、`data_source.undeleted` と、必要な親 `database.created/deleted/moved/undeleted` を候補とする。旧 `database.content_updated`・`database.schema_updated` は `2025-09-03` 世代で data source 側に移った。 |
| 本文・共有 | 本文のブロック変更が必要になれば `page.content_updated`。共有設定変更には購読可能な `page.permissions_updated` があるが、権限喪失時の配送やワークスペース全体の権限・メンバー変更の網羅には依存しない。 |

[イベント一覧・スキーマ例](https://developers.notion.com/reference/webhooks-events-delivery) · [Connection Webhooks の制限](https://www.notion.com/help/create-integrations-with-the-notion-api#connection-webhooks)

## 2. Todoist

| 項目 | 公式文書で確認した内容と調査上の判断 |
| --- | --- |
| 登録・個人利用 | **App Management Console** でアプリを登録し、公開 HTTPS callback（URL に明示ポートなし）と購読イベントを設定する。アプリを認可した全利用者が配送対象。自分で作成したアプリでも、自分のアカウントで OAuth の認可とコード交換を完了して受信を有効化する。個人利用の手順は公式に記載されている。 [Webhooks](https://developer.todoist.com/api/v1/webhooks.md) |
| 認証・既存トークン | 受信はアプリの `client_secret` による HMAC 検証。同期エンジンの API 呼び出しには公式に個人 Bearer トークンも利用できる。Webhook の有効化には OAuth が必須で、既存 CLI の API 呼び出しを OAuth に全面移行する要件は確認できなかった。既存トークンを維持し、同一ユーザーが別途 OAuth を認可する案を第一候補とする。その組合せで個人トークン経由の各書き込みが通知されるか、認可トークンの未使用・期限切れ・失効後に購読がどうなるかは未確認。 [認可](https://developer.todoist.com/api/v1/authorization.md) · [Webhooks](https://developer.todoist.com/api/v1/webhooks.md) |
| Scope | Webhook 専用またはイベント別の必須 scope は確認できなかった。最小権限の候補は `data:read`。対象イベントの配信を別途承認した試験で確認する。将来 OAuth をエンジンへ導入する場合、読み書きは `data:read_write` の適合を API ごとに確認する。通知のために削除権限を要求する根拠はない。新規アプリで OAuth の API トークンを使う場合は公式の refresh token とローテーション要件も適用される。 [scope と更新](https://developer.todoist.com/api/v1/authorization.md) |
| タスク・関連エンティティ | `item:added`、`item:updated`、`item:completed`、`item:uncompleted`、`item:deleted`。専用の `item:moved` は公開一覧にない。プロジェクト間・セクション間・親子変更に対する `item:updated` への割当と通知網羅性は未確認。section と project はそれぞれ `added/updated/deleted/archived/unarchived`、label は `added/updated/deleted` がある。階層・順序の変更や親の削除の波及通知を前提にできない。 [イベント一覧](https://developer.todoist.com/api/v1/webhooks.md#configuration) |
| 繰り返し | ユーザー直接操作の `item:updated` には `event_data_extra.old_item` と `update_intent` が付き得る。`item_completed` 等で、繰り返しタスクの完了による更新と延期を区別する例がある。各クライアントや API 操作でのイベントの組合せ、履歴の再現性、繰り返し終了時の挙動は未確認。 [追加メタデータ](https://developer.todoist.com/api/v1/webhooks.md#events-extra) |
| ペイロード・主体 | `event_name`、配送対象アカウントの `user_id`、`event_data`、起動主体の Collaborator `initiator`、`triggered_at`、`version`、任意の `event_data_extra`。タスクの `event_data` でタスク ID、`project_id`、`section_id`、`parent_id`、タスク側の `user_id` 等を取得できる。移動元は `old_item` がある場合の手掛かりにとどまる。アプリ起源を確実に示す識別子や自身の書き込みの配信・抑止の保証は未確認。同一アカウントの手動更新と API 更新を `initiator.id` だけで分離できない。 [配送形式](https://developer.todoist.com/api/v1/webhooks.md#request-format) |
| 署名・一意性 | raw body 全体をアプリの `client_secret` で HMAC-SHA256 にかけ、Base64 の `X-Todoist-Hmac-SHA256` を検証する。`X-Todoist-Delivery-ID` は通知ごとに一意で、同じ通知の再送でも維持される。署名対象は本文で、Delivery ID ヘッダー自体は含まれない。別アプリ・複数ユーザーの通知を横断する業務イベント ID は確認できなかった。署名のある初回チャレンジ等の手順は記載なし。 [ヘッダー](https://developer.todoist.com/api/v1/webhooks.md#request-header) |
| 遅延・順序・停止 | 遅延・順不同・不達を許容するよう公式が明記。最大遅延や配信 SLO は未確認。HTTP **200** が必要で、他の応答や接続失敗は再試行対象。15 分後の再試行、最大 3 回と記載される。長期停止後の Webhook 履歴の取得・再生は未確認。 [注意事項と Failed Delivery](https://developer.todoist.com/api/v1/webhooks.md) |
| Free・制限 | Beginner は無料。API の利用は無料と明記され、一般の item/project 等の Webhook に有料要件の記載は見つからなかった。個人の Beginner アカウントでの登録・受信と購読数量上限は未確認。個人プロジェクト上限は 5 件。`reminder:fired` は通知対象者の個人プランに依存する。本件では使用しない。 [開発者向け API 概要](https://developer.todoist.com/api/v1/#tag/Developing-with-Todoist) · [Webhooks](https://developer.todoist.com/api/v1/webhooks.md) · [料金表](https://www.todoist.com/pricing/) |

### API 枠との関係

- Todoist API v1 の公開値はユーザーごとに 15 分で **partial sync 1,000 / full sync 100**、1 要求の Sync コマンドは最大 100。現行はプロジェクトのアクティブ一覧や個別 GET が REST、主体確認に `/sync` の `sync_token=*` と `resource_types=["user"]`、更新・完了などに Sync コマンドを使う。試算の Todoist 総要求をそのまま Sync の枠と比較できない。REST の一律レート枠、主体確認のような限定リソースの分類、複数認証方式間の枠の扱い、配送が API 枠へ計上されるかは公開文書から確定できなかった。Webhook を受けて実施する API 読み取り・書き込みは各 API の制限を受ける。 [Request limits](https://developer.todoist.com/api/v1/request-limits.md) · [クライアント](../src/todoist/client.rs) · [Sync コマンド](../src/todoist/sync.rs)
- Notion は Connection ごとの 60 秒の枠（Business・Enterprise 600 回、それ以外 180 回）、ワークスペースで共有する枠、データソース query の別枠（Connection ごとに概ね毎秒 3 回）を記載している。現行の Notion 送信間隔と 429 保護は維持する。`public_api_request_blocked` は再試行で解消しないアクセス制限として公式に区別される。配送と REST 枠の共有に関する保証は確認できなかった。 [Notion Request limits](https://developers.notion.com/reference/request-limits)

## 3. 現行エンジンとの整合性

| 保護・入口 | 通知方式との接続点 |
| --- | --- |
| Capture・Dormant・`may_complete` | 通知後も対象・主体・Notion の課題と授業・Todoist の一覧と必要な個別観測を現行 Capture で取得する。休止は Capture 全体と各紐付けの条件から計算する。`may_complete` の候補や未解決意図は休止を無効にし得る。通知上の対象 ID や「完了」はこの評価の入力に加えない。休止中の完了済みタスクの削除・対象外移動などは、通常 Capture を起こしても全件確認まで見えない場合がある。 |
| `RunLatch`・適用直前の再照合 | 同一 apply 中に休止無効を固定し、処理予算の選択と観測矛盾を保持する。最初の適用前は最新 Capture のハッシュ、その後は `verify_remaining` で残りの計画、隔離、所有・上限に関わる条件、活性 ID、適用済み操作の期待状態を比較する。完了の単票観測と読み戻しも維持する。 |
| dry-run・計画ハッシュ・承認 | dry-run の計画ハッシュは `todoist-integrated-v7`。通常承認は `integrated-sync-v5`、復旧承認は `integrated-sync-v2`。対象・主体・方向・設定・上限・StateStore の文脈に結び付く。通常適用と復旧は対応する方向別承認と確認済みハッシュを通す。通知は待ち行列への受付に限定する。 |
| StateStore・Writer lock・意図 | 読み取り専用プレビューとは別に、同一対象の唯一の稼働 StateStore と Writer lock を使い、承認、適用、復旧、復元を直列化する。失敗時は保存済み UUID・元ペイロード・観測・隔離を引き継ぐ。Todoist の再送期限は現行 CLI の 13 日。結果不明の場合に通知を受けても成功扱いや意図の破棄を行わない。片側再開の保留も維持する。 |
| 上限・予算・矛盾 | 安全上限を処理予算より先に評価する。選外の `Deferred` は次のプレビューに残し、`LocalState` の後は再プレビューする。所有権（紐付け・管理ラベル・手動項目の保護）と `detail_conflicts` の保留・診断を維持する。 |
| 429・全件確認 | 発生元と `Retry-After` を受け取り、実行間の延期にも使う。現行 Run 内の遮断や短い読み取り再試行はエンジンが担当する。`--full-observation` は独立した読み取り操作、ハッシュなし、書き込みなし、途中再開なし。未読・失敗を含む確認は不完全として扱い、異常の通知はエンジン外に置く。 |

[Capture とプレビュー](../src/todoist_sync/integrated/execution/preview.rs) · [適用と RunLatch](../src/todoist_sync/integrated/execution.rs) · [CLI の承認・終了結果](TODOIST-SYNC-CLI.md) · [性能設計 §3–9](TODOIST-PERFORMANCE-OPTIMIZATION.md) · [完了同期](TODOIST-COMPLETION-SYNC.md) · [復旧](TODOIST-STATE-RECOVERY.md)

**イベント内容を直接証拠にする案**は、現在値の取得を減らし得る一方、遅延・集約・欠落・順序逆転、削除や移動での対象判定、書き込み直前の変更、観測矛盾の検出に対応できない。署名は送信元と本文の完全性を検証する。対象の所有権、現行の Notion 状態・Todoist 階層・復旧意図の確定は Capture と StateStore に依存する。**同期要求として扱う案**では Capture 1 回あたりの負荷は現行どおりで、集約と補助周期で起動回数を調整でき、既存の安全条件を使える。

既存の定期実行は Moodle → Notion の macOS LaunchAgent と Python runner で、外側の `flock`、固定 CLI、設定確認、集約ログ・通知を持つ。Todoist の定期実行は未実装。また、既存 Web の `WebSyncCoordinator` は同一プロセスで single-flight と冪等キーを持つが、実行中の別要求は現在の run に合流し、再起動後の永続キューを持たない。通知後の追いかけ実行には提案書の世代管理が必要。 [定期実行](MOODLE-RECURRING-LAUNCHAGENT.md) · [runner](../scripts/run-recurring-sync.py) · [既存 Web 同期](PHASE-WEB-4A.md) · [Web 実装](../crates/web-server/src/web_sync.rs) · [引き継ぎ](HANDOFF.md)

## 4. 同期方式の比較

| 方式 | API 消費・遅延 | 取りこぼし・停止・復旧 | 安全性・実装規模・保守 |
| --- | --- | --- | --- |
| A. 定期ポーリング | 変更なしでも毎周期 Capture。稼働・観測成功時の検出待ちは概ね周期以内。 | 停止中は取得できない。再起動時の Capture で現状を再観測。中間状態の履歴は保証できない。 | 既存 CLI を利用し最小規模。追加の公開サービスが不要。短周期と API 負荷の調整が必要。 |
| B. Webhook のみ | 受信を集約できれば削減。配送遅延と欠落で検出時刻に上限を置けない。 | 再送期間外・未配信・休止中の異常が残り、次の通知や手動確認まで収束しない。 | Capture を維持すれば誤書き込みは抑制できる。受信・署名・経路に依存し、欠落時の保守が難しい。 |
| C. Webhook＋補助ポーリング | 配送・集約後に早期プレビューし、定期 Capture を減らせる。 | 再起動時と補助周期で現在状態を補足する。休止中の確認は別スケジュール。長期停止時は必要に応じ外部保存。 | 現行エンジンをそのまま使える。永続要求管理・公開受信の運用が増える。Webhook を停止して A に戻せる。 |
| D. Webhook＋差分同期 | 一部の読み取りに削減余地。初回・再構築・全件確認・直前照合の費用が残る。 | カーソルとローカル像の両方を復旧する必要がある。差分の欠落時は基準から再構築。 | 差分の完全性と現行観測との等価性の証明が必要。変更規模・サービス依存・保守負担が最大。 |

**D の調査範囲。** Todoist `/sync` は初回の `*` と後続の `sync_token` による差分取得を公式に提供する。大規模アカウントの初回像は遅れる場合がある。現行の個別観測を置き換えるには、長期停止後の token、全イベントを通じた削除・移動・再開・繰り返し・階層、対象範囲の変更、保存済み意図の読み戻しとの等価性の確認が必要。完了一覧の完了日ベースの指定範囲は 1 要求あたり最大 3 か月で、取得可能な履歴の保持期間とは別。全紐付けの現在状態には引き続き個別観測が要る。Notion はデータソース query の `last_edited_time` 条件を提供する。ゴミ箱への移動、別データソースに移ったページ、権限喪失、関連先変更を網羅する版付きの差分フィードは確認できなかった。今回は D の公式根拠の調査にとどめる。 [Todoist API の Sync・Tasks Completed By Completion Date](https://developer.todoist.com/api/v1/) · [Notion のフィルター](https://developers.notion.com/reference/filter-data-source-entries)

## 5. 自宅サーバーへの配送とセキュリティ

両プロバイダーを運用するには、維持できる公開 HTTPS URL が必要。1 つの専用ホスト名にプロバイダー別 POST 経路を設けられる。自宅サーバー停止時に受付済み要求を保つ場所と、公開経路の費用を分けて比較する。金額は確認日時点の米ドル表示、税・為替・地域・オプションで変動する。

| 選択肢 | 構成・費用 | 自宅停止・VPN 時の挙動 |
| --- | --- | --- |
| Cloudflare Tunnel | Cloudflare アカウントと Cloudflare 管理下の DNS ゾーンが必要。既存ドメインを使える。新規の例は Cloudflare Registrar の .com 登録・更新とも **US$11.17/年**。Free 枠の TLS・WAF・DDoS 保護を利用でき、レート制限ルールは Free では 1 本、機能差あり。名前付き Tunnel は外向き接続で自宅へのポート開放不要。Quick Tunnel は一時 URL の試験用途。 | Tunnel 自体に自宅停止中の永続通知保持はない。外向き 7844（QUIC UDP または HTTP/2 TCP）、DNS・通常の API 接続への VPN の影響を試験する。 [Tunnel](https://developers.cloudflare.com/tunnel/get-started/) · [Quick Tunnel](https://developers.cloudflare.com/tunnel/get-started/quick-tunnels/) · [ポート](https://developers.cloudflare.com/cloudflare-one/networks/connectors/cloudflare-tunnel/configure-tunnels/tunnel-with-firewall/) · [料金・保護](https://www.cloudflare.com/plans/) · [WAF](https://developers.cloudflare.com/waf/) · [ドメイン価格](https://pricing.registrar.cloudflare.com/?q=com) |
| ポート開放＋リバースプロキシ | 自宅の到達可能な IP、ルーター・FW、安定 DNS、HTTPS 443、証明書の自動更新を管理。到達性は CGNAT・ISP・IPv6・動的 IP に左右される。ドメイン費用は既存資産・TLD 次第。Let's Encrypt の証明書自体は無料。ACME の認証方式に応じ追加経路を検討。 | 自宅停止中の永続受付はない。VPN によるデフォルトルートや応答経路の変化を確認する。プロキシの接続数・レート制御、パッチ更新、DoS 対策と自宅回線の容量管理が必要。 [Let's Encrypt FAQ](https://letsencrypt.org/docs/faq/) |
| 外部受信＋永続キュー | 例は Cloudflare Workers＋Queues。提供ホスト名を両社が受け付ければ独自ドメイン費用は省ける。自宅は pull でポート開放不要。Queues Free は **10,000 operations/日、保持 24 時間、128 KB/メッセージ**。小さい 1 メッセージの正常配送は通常 3 operations。Paid の保持は最大 14 日に設定可能。Workers 側の枠も別に適用される。 | 外部で署名を検証し、最小の要求を永続保存してから 200。自宅はローカル保存後に外部 ACK。停止中は保持期間内で蓄積し、期限・容量超過は起動時と補助ポーリングで補足。自宅の VPN は主に pull と API 側に影響する。 [価格](https://developers.cloudflare.com/queues/platform/pricing/) · [上限](https://developers.cloudflare.com/queues/platform/limits/) · [Pull consumers](https://developers.cloudflare.com/queues/configuration/pull-consumers/) · [Workers limits](https://developers.cloudflare.com/workers/platform/limits/) |
| VPS の受信プロキシ | VPS の公開 HTTPS で受信し、自宅から VPS へ pull または私設経路で取り込む。自宅はポート開放不要。VPS、任意のバックアップ・ドメインの費用がかかる。価格例は DigitalOcean Basic の US$4/月から。OS 更新、証明書、監視を自前で運用。 | 中継だけの場合は自宅停止中の永続保持がない。VPS の永続キューを設ける場合は設定した保持・容量・バックアップに従う。VPN は自宅側の pull、私設経路、API の到達性に影響し得る。 [Droplet の価格例](https://www.digitalocean.com/products/droplets#faq) |
| Webhook を使わない | 自宅の outbound HTTPS と既存 CLI。公開 URL・ドメイン・受信サービスの追加費用なし。 | 停止中は同期が止まり、起動時の Capture と定期ポーリングで現状を取得する。大学 VPN 中の通常 API への到達性は必要。 |

### 受信と同期の権限境界

- 公開側は固定ホスト・固定 POST 経路のみ。受信プロセスは購読・アプリの署名検証に必要な秘密と、限定した enqueue 権限だけを持つ。Todoist の `client_secret` は OAuth のアプリ秘密でもあるため、認可コード・access/refresh token や交換処理から分離し、失効・ローテーション手順を設ける。同期プロセスと LMS は別の OS 主体とし、受信側から StateStore、承認ファイル、API トークン、LMS/VPN の資格情報へアクセスできないようにする。
- 受信サイズ・ヘッダー・同時接続数・時間・送信元別および全体のレートに上限を設け、検証の前にサイズを絞る。例えば 128 KiB の body 上限は検討値。両社の最大配送サイズの保証として扱わず、適正配送を拒む場合の監視と補助ポーリングを設ける。TLS 終端後も raw body を保ち、HMAC 検証後に strict な型・必須項目・固定の設定済み対象を確認。WAF のブラウザー向けチャレンジを受信経路に適用すると製品側が通過できない可能性がある。
- Notion は購読・workspace・Connection、Todoist はアプリ用経路・配送対象の `user_id` を検証する。親・project・タスク ID が曖昧な移動／削除は、認証済み同一アカウントの固定対象に限定した低コストな dirty 通知に集約する。本文の ID・URL で対象、コマンド、設定、取得先を選択しない。別テナント、偽署名、サイズ超過や不正入力を拒否する。
- リプレイ対策は永続の期限付き重複排除と受付制限を併用する。Todoist の Delivery ID だけではヘッダーを差し替えた同一本文を識別できないため、検証済み本文の鍵付きダイジェストも候補とする。イベント時刻を使う場合は配送遅延・再送・時計ずれを考慮し、期限外の正規配送が欠落しても補助ポーリングで補う。本文・署名・メールアドレスをログに記録しない。
- VPN による DNS・デフォルトルート・出口 IP・FW・戻り経路への影響は自宅 Ubuntu で未検証。接続前・接続中・切断後に受信、外部 pull、通常 API と大学向け通信を分けて検証する。LMS プロセスのネットワーク分離を候補とし、大学の接続方針を守る。契約・設定・公開方式は利用者の判断後に扱う。 [大学通信の方針](WEB-NETWORK-SECURITY.md)

## 6. API 消費量の試算

単位は HTTP 要求数。以下の組は **Notion / Todoist**。Windows 5E-5E-2 の合成測定（run B＋ストレス）を基準とする。macOS 5E-5E-3 は通常 48 条件の要求数が一致。1,000・5,000 件は Windows の記録、大規模の macOS・Ubuntu と実 API は未確認。料金やネットワーク所要時間はこの要求数から算出しない。 [Windows 正式 CSV](benchmarks/5e-5e/windows/results-after.csv) · [macOS 記録](benchmarks/5e-5e/macos/README.md)

### 変更なしの dry-run と補助周期

24 時間稼働、授業 10 件、アクティブ 10 件、Notion の課題ページは完了済み K＋10、授業 relation の追加ページ取得・Todoist 祖先／セクション GET・再試行・未解決意図なし。通常は 1 Capture、`unchanged` で apply を省く。Notion は `3 + ceil((K+10)/100) + 1`。Todoist は主体・プロジェクト・一覧で 3。300 件は同じ fixture 形状への外挿。既存の性能計画の 350 ページの例も同じ 8 要求になる。

| 完了済み | 1 回 | 5 分ポーリング（288 回/日） | Webhook＋15 分（96 回/日） | Webhook＋1 時間（24 回/日） | Webhook＋6 時間（4 回/日） |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 100 | 6 / 3 実測 | 1,728 / 864 | 576 / 288 | 144 / 72 | 24 / 12 |
| 300 | 8 / 3 算出 | 2,304 / 864 | 768 / 288 | 192 / 72 | 32 / 12 |
| 1,000 | 15 / 3 実測 | 4,320 / 864 | 1,440 / 288 | 360 / 72 | 60 / 12 |
| 5,000 | 55 / 3 実測 | 15,840 / 864 | 5,280 / 288 | 1,320 / 72 | 220 / 12 |

右 3 列は受信起動ゼロの日の補助周期分。30 日換算は日量の 30 倍。重複、自己更新、手動要求、LMS バッチ、予定との吸収を経た**追加の実行数**を `E` とすれば、両者の 1 回あたりの値にそれぞれ `E` を掛けて加える。例えば追加 12 回/日の読取相当で、補助 15 分・1 時間・6 時間は 108・36・16 回。5 分の 288 回に対して **62.5%・87.5%・94.4%** 減。1,000 件なら順に 1,620 / 324、540 / 108、240 / 48。これらは変更なし相当の比較で、効果測定やトラフィック予測ではない。Webhook の受信が 100 件あっても、全件が単一の待ち時間に収まるならプレビュー 1 回、実行中に追加が来れば後続が必要になる。同一変更の適用が予定枠を使う場合は下表の**増分**で計上する。

### 書き込み・復旧の追加負荷

既存の計画を確認して 1 件適用する例。右端は直前の表で既に数えた 1 回を差し引いた増分。適用後の自己更新等で発生する追加プレビューは別計上する。 [Windows 正式 CSV](benchmarks/5e-5e/windows/results-after.csv)

| 完了済み・操作 | 事前 dry-run | apply | 合計 | 通常 1 回からの増分 |
| --- | ---: | ---: | ---: | ---: |
| 100・作成 1 | 6 / 3 | 18 / 12 | 24 / 15 | 18 / 12 |
| 100・更新 1 | 6 / 3 | 12 / 8 | 18 / 11 | 12 / 8 |
| 100・Todoist 完了 1 | 6 / 104 | 18 / 221 | 24 / 325 | 18 / 322 |
| 100・Notion 完了 1 | 7 / 104 | 24 / 220 | 31 / 324 | 25 / 321 |
| 1,000・更新 1 | 15 / 3 | 30 / 8 | 45 / 11 | 30 / 8 |
| 1,000・混在 6（作成 2・更新 2・各方向の完了 1） | 16 / 1,005 | 144 / 8,084 | 160 / 9,089 | 個別 fixture の比較 |
| 5,000・更新 1 | 55 / 3 | 110 / 8 | 165 / 11 | 110 / 8 |

300 件の単一更新は同じ条件で **24 / 11** と算出。作成は更新より新規紐付けと追加 Capture があり、完了は休止無効と単票観測を伴う。具体的な作成・完了・復旧の性能を 300・5,000 件で実測したと扱わない。回復経路の費用は意図の状態・方向・障害時点で変わる。例として `write-lost-after-apply` の base は復旧を含む 5 周期・9 段階で、100 件 **134 / 1,640**、1,000 件 **278 / 15,140**。同じ 100 件の observed は **134 / 1,759**。Base / observed は観測条件の異なる既存障害 fixture で、単独 recover の費用ではない。 `budget-semester-start` の base は 100 件で 4 周期 **547 / 4,001**。予算は複数周期へ分散し、総要求を減らす仕組みではない。 [障害 base](benchmarks/5e-5e/windows/fault-results-base.csv) · [障害 observed](benchmarks/5e-5e/windows/fault-results-observed.csv) · [処理予算](benchmarks/5e-5e/windows/budget/budget-totals.csv)

### 恒久保留と全件確認

方向が有効な繰り返し・親付き候補、対象アクティブ一覧に戻らない候補などで休止が無効になると、完了済み K 件の個別 GET が各 Capture に復帰する。下表は 1 候補分を追加して **K＋4** の Todoist 要求とした感度試算（Notion は上の基準値、Writer の追加観測・祖先・セクション・429・未解決の個別観測は別）。全件確認は同じ fixture 形状の追加 1 回のモデルで、全紐付けの分類・祖先・再試行・予算により変動する。 [休止が無効になる条件・全件確認モデル](TODOIST-PERFORMANCE-OPTIMIZATION.md#39-api-回数モデル再計算)

| 完了済み | 休止無効の Todoist/回 | 5 分/日 | 15 分/日 | 1 時間/日 | 6 時間/日 | 全件確認 1 回（Notion / Todoist） |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 100 | 104 | 29,952 | 9,984 | 2,496 | 416 | 6 / 103 |
| 300 | 304 | 87,552 | 29,184 | 7,296 | 1,216 | 8 / 303 |
| 1,000 | 1,004 | 289,152 | 96,384 | 24,096 | 4,016 | 15 / 1,003 |
| 5,000 | 5,004 | 1,441,152 | 480,384 | 120,096 | 20,016 | 55 / 5,003 |

日量は全予定が休止無効で、全回を起動・完走できると仮定した要求規模。長時間実行は single-flight で予定を集約し、レート制限や待ち時間で完走できないことがある。通常 dry-run が `F` 回、うち休止無効が `d` 回なら Todoist の基礎は `3F + (K+1)d`。これに適用・復旧・全件確認を加える。例えば 1 時間補助＋追加 12 回、1,000 件で休止有効の日量は **540 / 108**。全件確認を毎日行う日は **555 / 1,111**、週 1 回なら日平均 **約 542 / 251**。5,000 件の全件確認では Todoist の既定 200 ms 間隔だけで約 17 分が下限の目安で、通信・再試行は別。異常時の繰り返し起動は効果を相殺するため、保留・429・予算・全件確認に個別の運用判断が必要。

## 7. 公式資料の版と残る確認事項

以下の公開資料を 2026-12-03（日本時間）に確認した。

| 資料 | 対象版・位置づけ |
| --- | --- |
| [Notion Webhooks](https://developers.notion.com/reference/webhooks) · [配送](https://developers.notion.com/reference/webhooks-events-delivery) · [API Versioning](https://developers.notion.com/reference/versioning) · [データソース query](https://developers.notion.com/reference/query-a-data-source) | 公式 REST 最新版は `2026-12-01`。現行 CLI は `2026-03-11` 固定。最新版への切替では `filter_properties` 未指定の query がタイトルだけを返すため、Webhook 導入とは独立した互換性確認が必要。配送 JSON の `api_version` はイベントを整形した版で、公式例には `2022-06-28` もある。新規購読で実際に使われる版・スキーマは将来の承認済み試験で確認する。 |
| [Todoist API](https://developer.todoist.com/api/v1/) · [Webhooks](https://developer.todoist.com/api/v1/webhooks.md) · [OAuth](https://developer.todoist.com/api/v1/authorization.md) · [制限](https://developer.todoist.com/api/v1/request-limits.md) | REST と `/sync` は API v1。配送 JSON の `version` はアプリ設定の版で、公式例は `"10"`。実際に選べる版とイベントの組合せは未確認。 |
| [Cloudflare Tunnel](https://developers.cloudflare.com/tunnel/get-started/) · [Queues](https://developers.cloudflare.com/queues/platform/limits/) · [Let's Encrypt](https://letsencrypt.org/docs/faq/) · [DigitalOcean](https://www.digitalocean.com/pricing/droplets) | 配送インフラの公式文書・料金表。表の費用と枠は将来設定する時点で再確認する。 |

承認後の優先確認は、Reader のアクセス境界・購読版と自他 Connection の通知、Todoist Beginner での `data:read` 配信と個人 API トークンでの更新、移動・共有解除・繰り返し・階層での配送、受信時刻と再送の実測、Ubuntu と VPN での到達性。Notion の説明にある配送目安や Todoist の再送は、現在状態を定期確認する代わりになる配送保証として扱わない。
