# Webhook の公開、VPN 共存、実環境検証の詳細設計

**未承認の実装仕様案**（2026-12-03、日本時間）。名前付き Cloudflare Tunnel・独自ドメイン・ルーターのポート開放なし・外部永続キューなしは利用者承認済み。以下の公開設定、上限値、運用と検証手順は別途承認を受ける。本調査では契約、実登録、通信試験、VPN や OS の設定変更を行っていない。 [前回の公式仕様・費用調査](WEBHOOK-RESEARCH.md)

## 1. Tunnel と公開範囲

独自ドメインを他用途と共用する場合も、例えば合成名 `hooks.example.net` を Webhook 専用にする。初期は 1 hostname で、`POST /webhooks/notion` と `POST /webhooks/todoist` だけを受ける。管理 UI、SSH、LMS/VPN、認可コールバック、同期実行 API、DB はこの hostname・Tunnel のルートに含めない。管理接続は既存の私設境界に従う。各受信器のメトリクスと稼働確認はローカルに置く。

| 層 | 構成候補 |
| --- | --- |
| DNS・TLS | Cloudflare 管理下のゾーンに専用 hostname。公開 HTTPS は Cloudflare の標準 TLS 証明書。Todoist の callback URL に明示ポートを付けない。平文の入口は拒否するか HTTPS へ誘導し、プロバイダーには最初から HTTPS を登録する。同じゾーンの他サービスとは配信ルートと資格情報を独立させる。 |
| 名前付き Tunnel | 初期候補はローカル管理で hostname、パスの完全一致、最後の `http_status:404` を宣言する。設定管理の方式はレビュー対象。リモート管理を選ぶ場合も受信側で同じ完全一致を強制し、設定の実効値を確認する。 |
| cloudflared → 受信器 | 初期候補は UNIX の HTTP socket。同一ホスト上で cloudflared と受信 UID 専用の接続グループを持たせ、スケジューラーの IPC は別ディレクトリ・別 ACL。TCP が必要なら `127.0.0.1` の専用 listener とし、LAN・IPv6 wildcard に bind しない。ループバックの他プロセスからの到達を考慮し、受信側 HMAC は同じく必須。 |
| パス・メソッド | Cloudflare 側の一致と受信器の固定ルーティングの二重検査。未知のホスト・パスは 404、既知のパスの非 POST は 405。不要な query、パスの表記変種、書き換えとリダイレクトを許可しない。現在の cloudflared がパスを書き換えず転送しても、パーサー・バージョン差を合成で検査する。 |
| Cloudflare の保護 | Free の DDoS 保護、Free Managed Ruleset、1 本のレート制限ルールが候補。Free の条件は Path と計数 IP などに制約がある。2 経路を 1 ルールで保護する場合、送信元 IP の共有とバーストを測り正規配送を遮断しない設定を選ぶ。ブラウザー向け challenge と変換・キャッシュをコールバックに適用しない。アプリの上限と署名・再送対策は別に必要。 |
| Access | Access のサービス認証は専用ヘッダー（単一カスタムヘッダー設定も可能）を要求できる。Notion Connection Webhook と Todoist Webhook がその任意ヘッダーを設定できる公式根拠は確認できなかった。公開受信に Access を必須とする構成は初期に採用しない。将来の管理用途は私設の別 hostname・別認証で扱う。Notion ボタンのカスタムヘッダーは別の契約。 |

ローカル管理のレビュー用断片。置換前は合成 hostname と socket で、認証情報を含まない。実設定の作成や検証は承認後。

```yaml
ingress:
  - hostname: hooks.example.net
    path: ^/webhooks/notion$
    service: unix:/run/assignment-webhooks/http.sock
  - hostname: hooks.example.net
    path: ^/webhooks/todoist$
    service: unix:/run/assignment-webhooks/http.sock
  - service: http_status:404
```

公開側の TLS は Cloudflare edge で終端し、cloudflared への Tunnel は暗号化された外向き接続。最後の Unix socket は同一ホスト上の ACL で保護し、HTTP の raw body をそのまま処理する。公開経路は設定上の到達性とアプリ権限の両方を試験する。Free の枠・ドメイン価格（例 `.com` の登録・更新 US$11.17/年）は調査時点の値で、購入前に再確認する。 [Tunnel の構成](https://developers.cloudflare.com/tunnel/configuration/) · [ローカル ingress](https://developers.cloudflare.com/tunnel/features/locally-managed-tunnels/configuration-file/) · [Unix socket と routing](https://developers.cloudflare.com/tunnel/concepts/routing/) · [WAF](https://developers.cloudflare.com/waf/) · [レート制限](https://developers.cloudflare.com/waf/rate-limiting-rules/) · [Access サービストークン](https://developers.cloudflare.com/cloudflare-one/access-controls/service-credentials/service-tokens/) · [ドメイン価格](https://pricing.registrar.cloudflare.com/?q=com)

## 2. 受理・署名・鍵管理

1. Content-Type の JSON、対象パス、メソッド、ヘッダー、本文長、同時接続を検査する。試験候補は raw body 最大 128 KiB、ヘッダー合計 16 KiB、読取 5 秒、受付 IPC 2 秒、同時処理 8。動的に長さを検査し、圧縮された本文の展開や転送中の再整形は行わない。いずれも製品からの最大値を示す数値ではない。適正配送が拒まれないか、上限超過時にプロバイダーがどう再送するかを専用環境で観測する。
2. raw body の HMAC を定数時間比較する。Notion は `X-Notion-Signature: sha256=<hex>` と `verification_token`、Todoist は `X-Todoist-Hmac-SHA256` の Base64 とアプリの `client_secret`。検証候補は経路に設定済みの鍵に限定する。受信本文の ID で任意の鍵を選ばせない。未知の形式、重複した署名・配送 ID ヘッダー、検証失敗を拒否する。秘密・本文・署名をログやトレースに出さない。`User-Agent` や転送元 IP は補助診断に限る。署名の後で JSON を解析し、予め設定した主体・購読の組に照合する。 [Notion の署名](https://developers.notion.com/reference/webhooks) · [Todoist の署名と再送](https://developer.todoist.com/api/v1/webhooks.md)
3. Notion は workspace・subscription・integration、Todoist はアプリ専用経路と配送対象の `user_id` に固定。対象データソースと課題／授業のイベント、Todoist の item/project/section/label イベントから購読する集合を設定する。確実に別対象と分かるものは起動せず、移動・削除で所属が曖昧なら、認可された同じアカウントの固定対象へ集約する。自己更新でも主体だけを理由に破棄しない。未対応イベント版・種別は観測に回さずに診断し、正規対象の変更は補助周期で補う。初期は通常要求だけを作り、全件確認・書き込み・復旧・LMS を起動させない。
4. Notion は購読とイベント UUID、Todoist はアプリ・対象と Delivery ID、および署名で保護された同一 raw body の鍵付きダイジェストをローカル DB の重複キーとして使う。Todoist の Delivery ID は本文署名の外にある。本文のハッシュと時刻検査を併用し、保持切れと時刻不正を監視する。候補は signed timestamp に対する最大経過 Notion 48 時間・Todoist 24 時間と、キー保持 72 時間。将来時刻の許容は例として 5 分、時計が未確認の間は期限によるキー削除を停止し、受理を再送可能な失敗へ回す。Notion の約 24 時間、Todoist の 15 分後・最大 3 回という再送を踏まえた試験値で、遅れて届く正規配送の完全性を保証しない。 [Notion の配送](https://developers.notion.com/reference/webhooks-events-delivery) · [Todoist の配送](https://developer.todoist.com/api/v1/webhooks.md)
5. 受付 IPC の COMMIT が済んでから、受理または既に受理した配送には **200**。Todoist は 200 以外を失敗とする。無効な署名／対象には 4xx、上限超過には適切な 4xx、IPC・ディスク・時刻等で永続受付できない正規候補には 503 を候補とする。明示的な購読対象外イベントを確認のみで 200 とする場合は受付とは別の固定結果を記録する。破棄理由の個別内容は応答に出さない。COMMIT 後に応答を失っても同じ世代を再利用する。 [要求 IPC と重複処理](SYNC-REQUEST-DESIGN.md)
6. 秘密は OS ユーザーごとに分割し、候補は systemd でサービス専用資格情報として供給する。cloudflared の Tunnel 資格情報、受信 HMAC 鍵、通常 API の資格情報、LMS/VPN 資格情報を互いに渡さない。Todoist `client_secret` は OAuth のアプリ秘密でもあるため、認可コード・access/refresh token や交換処理は公開受信器から隔離する。資格情報ファイルと操作履歴は別管理し、サービス状態のログには鍵版、受理・拒否の件数、最終時刻、診断だけを残す。 [systemd の資格情報](https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html#Credentials)

### 初回検証、ローテーション、停止

| 操作 | 設計候補 |
| --- | --- |
| Notion の初回検証 | 管理者が対象の近接した短い検証窓をローカルで有効化し、登録直後の `verification_token` だけを特別処理で保護領域へ保留保存する。初回 POST を通常の署名済み配送や設定変更として扱わない。値は nonce を含む作業記録とともに特権操作で受領し、ログと公開応答に含めない。検証画面への手動入力と成功の確認後に鍵を有効化し、窓を閉じる。未検証の token で稼働鍵を上書きしない。初回トークンは署名前のため、検証成功を管理操作の条件とする。 |
| Todoist の初期取得 | 管理側でアプリと callback、イベント種別を登録し、アプリ作成者自身も OAuth 認可を完了する。scope は最小候補の `data:read` を検証する。provider の Webhook 鍵はアプリの秘密。受信器は OAuth リダイレクト先にしない。 |
| 更新 | 鍵 ID と対象の紐付けを管理し、新鍵を登録してから配信を検証する。並行受理の期間はプロバイダーが重複購読・鍵交換を許可する場合に限る。Notion の購読再作成や Todoist 側のアプリ変更でキーが変わる場合、旧経路は監視して解除する。鍵管理の変更によって猶予期間が不明なら、一時的にポーリングに戻し切り替え後に再照合。漏えい時の旧鍵は即停止とする。 |
| 停止 | 管理操作で新規受信を閉じ、必要なら Tunnel の公開ルートと購読を停止する。受理済み世代、復旧意図、権限停止の証跡を保持する。保守後の起動時再照合と日次全件確認を行う。外部の永続キューがないため、長期停止中の中間状態は復元できない。 |

## 3. 大学 VPN との共存

FortiClient／FortiGate の接続方式は大学プロファイルに従う。Fortinet は SSL VPN の split DNS が FortiOS 側の設定に依存することを記載している。アプリ単位の split tunnel を Linux でも使えるとは仮定しない。サーバーの実プロファイル、FortiClient／FortiOS の版、IPv4/IPv6、SSO、学内規則は未確認。 [FortiClient の SSL VPN と split DNS](https://docs.fortinet.com/document/forticlient/7.4.5/administration-guide/205286/configuring-ssl-vpn-connections) · [アプリ単位の split tunnel](https://docs.fortinet.com/document/forticlient/7.2.2/ems-administration-guide/29925/ssl-vpn) · [大学向け既存規則](WEB-NETWORK-SECURITY.md)

| 構成 | 期待と検証条件 |
| --- | --- |
| LMS と VPN を別ネットワーク領域に隔離 | 将来の優先候補。大学が認める場合に、VPN を専用ホストまたは VM などに置き、LMS 認証・大学向け経路のみを収める。専用ホストの受信／SaaS API に VPN 経路を共有しない。FortiClient の GUI/SSO、DNS、OS 要件、大学が許容する分離方式を確認する。namespace だけでホスト DNS/FW フックを隔離できるとは見なさない。 |
| ホスト VPN 中は通常同期を延期 | 初期の保守的な候補。明示された LMS 実行前に管理側で通常と全件確認の起動を止め、実行中の CLI は回収または自然終了を待つ。VPN 中もローカル要求を保持し、Tunnel が到達可能なときは受信を継続。VPN が DNS、デフォルト経路や外向き 7844 を阻害する場合は受信不能があり得る。切断後に通信回復を確認して照合を 1 回行う。大学の経路を独断で分割しない。 |

**Ubuntu で承認後に確認する行列。** VPN 未接続・接続確立中・接続中・切断直後・復帰後を区別する。各段階でデフォルトルート（IPv4/IPv6）、DNS の問い合わせ先と解決先、cloudflared の接続維持・再確立（QUIC UDP 7844、HTTP/2 TCP 7844）、Notion/Todoist HTTPS の出口と到達性、別端末からの合成 POST と 200、正規イベントと IPC の COMMIT、LMS の大学許可先だけへの接続を確認する。VPN で遮断された受信を成功に数えない。VPN が切れた後の DNS の戻り、経路の残留、連続再試行の有無、待っていた世代が 1 回の起動に集約されることを確認する。自宅トンネルの接続状態と外部から 200 を得たことは別々に観測する。 [Cloudflare の outbound 条件](https://developers.cloudflare.com/cloudflare-one/networks/connectors/cloudflare-tunnel/configure-tunnels/tunnel-with-firewall/)

## 4. 実環境での試験計画

ここに記載するのは将来、明示承認を得て行う試験。専用の Notion ワークスペース／データソースと課題、専用 Todoist テストアカウント／プロジェクト、一時 StateStore、専用鍵を用意する。承認ごとに対象、予定操作、時間・件数、削除や撤収を含む権限を確定する。本番の手動課題と資格情報は対象に含めない。証跡は時刻差、試行回数、合成 ID に置換した相関値、固定診断だけを保管する。

| 対象と開始条件 | 操作 | 期待値と終了条件 | 解除手順 |
| --- | --- | --- | --- |
| 共通準備。Phase 5 の検証・ネットワーク・公開・実試験がそれぞれ承認済み。合成 HTTP で許可範囲を検証済み。 | 専用 hostname に対しテスト送信、外部から管理ルートが閉じていること、正常署名・拒否・429 監視、時刻同期とディスク正常を確認。 | イベントの内容だけで書き込みや LMS が起動せず、成功応答が永続受付の後である。対象誤りや通信境界の違反があれば直ちに停止。 | 試験の公開ルートを閉じ、鍵を失効し、データの保持方針に沿って最小診断を残す。 |
| Notion Free の専用 Internal Connection。検証 token の保管と Reader 共有範囲が承認済み。 | Free の所有者で Reader 購読を登録・検証。ページ作成・状態・期限・優先度・授業 relation、授業のタイトルと schema を編集。ゴミ箱移動・復元・別データソース移動・共有外移動を専用データで検証。Reader の購読に対する別 Writer の API 更新、必要なら更新権限のある試験用 Connection の自分自身の購読も比較。 | 署名、版、識別子、親の有無、集約・順序・配送遅延を実測。Free と Reader の組合せ、bot の `authors` を検証し、期待と異なる通知は未確認事項として記録する。通知がなくても補助・全件の対象を照合。結果の範囲を試験条件に限定する。 | 購読を停止／削除し、検証用 token を破棄して共有を解除。変更・削除は専用の試験データのみ、承認範囲で行う。 |
| Todoist Beginner。専用アプリ、アカウント、callback、`data:read` の OAuth 試験が承認済み。 | 本人の認可前後で配信を比較し、`data:read` で受信可否を確認。手動操作と同一アカウントの個人 API トークン、必要なら試験用 OAuth 経路を区別。作成、更新、完了、再開、削除、プロジェクト・セクション移動、繰り返し、親子変更を専用データで行う。 | 署名と Delivery ID、actor、プロジェクト・ユーザー・タスク ID、追加フィールドの有無を比較。繰り返しや移動がどのイベントになるかは実測し、Delivery ID が同じ再送を 1 世代に集約することを確認。未配送は一定の観測窓を定めて記録し、仕様保証に格上げしない。 | 購読停止・アプリ設定解除、専用 OAuth 認可失効、専用 API トークンの失効・破棄、テストプロジェクトの管理終了。 |
| 配送・再送・停止。各社の試験対象を固定、書き込み権限は初期読み取り運用。 | 一時 503、タイムアウト、受理 COMMIT 後の応答途絶、自宅サービスの停止・再起動を順に試す。長期欠落は承認した時間枠で実測または合成する。VPN の前・中・後を上の行列で試験する。 | Todoist は 200 以外の失敗応答後の再送、Notion は指数バックオフの実際の受領を記録。重複による要求増加 0、整合しない順序での誤適用 0、再送が尽きても起動時照合で現在状態を観測。失敗時は判断と再開理由が記録される。 | 失敗注入を解除し、経路を停止して受付済み要求を確認。VPN は承認された手順で切断・復帰し、資格情報を破棄する。 |

Notion REST は現行 CLI の `2026-03-11` を使う。購読 JSON の `api_version` を試験記録へ保存しても CLI の `Notion-Version` を連動させない。最新版への切替とデータソース query のプロパティ取得条件の確認は別工程。 [API Versioning](https://developers.notion.com/reference/versioning) · [データソース query](https://developers.notion.com/reference/query-a-data-source)
