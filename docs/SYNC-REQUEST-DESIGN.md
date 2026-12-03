# 永続同期要求とスケジューラーの詳細設計

**未承認の実装仕様案**（2026-12-03、日本時間）。採用済みの方針は [提案書 第2版](EVENT-DRIVEN-SYNC-PROPOSAL.md) に記載。ここでは要求 DB、受付、CLI 結果と状態遷移を定める候補を示す。累積予約の安全性と無人の適用条件は [無人実行設計](UNATTENDED-SYNC-DESIGN.md) を参照。

## 1. 対象、要求と実行の単位

対象は管理者が登録する内部キーと設定の世代で引く。同一の正規化済み Notion データソース・Todoist アカウント／プロジェクトの組は一つ。StateStore を複製して並行稼働しない。受信入力はワークスペース、購読、アプリ、配送対象アカウントの検証済み設定に対応付け、本文で対象やファイルパスを選ばない。

- `normal` は手動、Webhook、補助ポーリング、起動時、LMS の確定後通知。通常の dry-run を入口にする。
- `full` は日次・管理者からの全件確認。通常照合の世代と別に進める。初期は Webhook にこの要求を許さない。
- 適用と手動復旧は、`normal` の観測で得た計画への管理操作として関連付ける。LMS 取得コマンドは別系統で承認する。正常な次回観測で候補が外部操作により解消したと確かめられれば、要求を収束として処理できる。監査には同期エンジンが適用した操作とは区別して記録する。

世代は lane 内の単調増加整数。**`requested_generation ≥ observed_generation ≥ completed_generation ≥ 0`**。 `observed_generation` は意味のある完全なプレビューまで。`completed_generation` はその世代範囲に未適用・延期・手動対応の候補が残っていないことを通常の再プレビューで確認した点を表す。`dormant` は当該 Capture の観測規則に従い、全件健全の宣言には使わない。全件確認側の「処理済み」は完全な観測と結果記録を意味し、検出した異常への対応は別途追跡する。

## 2. SQLite DDL 候補

下記を初期の論理スキーマとする。Stage 4-1 では台帳を未使用とし、無人実行工程で実際の計数との照合を追加する。時刻は UTC の整数ミリ秒、`run_id`、`worker_epoch`、`db_epoch` はランダム識別子。鍵・課題本文・CLI の生出力は格納しない。初期はプロセス単位の DB 所有と短いトランザクションを前提に rollback journal と `synchronous=FULL` を候補にする。接続ごとに `foreign_keys=ON`。DB の `user_version` を検査し、未対応版は読み書きを停止する。StateStore のジャーナル・ロック・`busy_timeout` には影響しない。 [SQLite のトランザクション](https://www.sqlite.org/lang_transaction.html) · [STRICT tables](https://www.sqlite.org/stricttables.html)

```sql
CREATE TABLE queue_meta (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    db_epoch TEXT NOT NULL,
    boot_id TEXT NOT NULL,
    last_wall_ms INTEGER NOT NULL,
    last_elapsed_ms INTEGER NOT NULL,
    clock_trusted INTEGER NOT NULL CHECK (clock_trusted IN (0, 1)),
    writes_locked INTEGER NOT NULL CHECK (writes_locked IN (0, 1))
) STRICT;

CREATE TABLE sync_target (
    target_id TEXT PRIMARY KEY,
    scope_fingerprint TEXT NOT NULL UNIQUE,
    config_revision TEXT NOT NULL,
    state_fingerprint TEXT NOT NULL,
    enabled INTEGER NOT NULL CHECK (enabled IN (0, 1)),
    stopped_reason TEXT
) STRICT;

CREATE TABLE request_lane (
    target_id TEXT NOT NULL REFERENCES sync_target,
    kind TEXT NOT NULL CHECK (kind IN ('normal', 'full')),
    requested_generation INTEGER NOT NULL DEFAULT 0,
    observed_generation INTEGER NOT NULL DEFAULT 0,
    completed_generation INTEGER NOT NULL DEFAULT 0,
    running_generation INTEGER,
    run_id TEXT,
    pending_first_ms INTEGER,
    pending_last_ms INTEGER,
    requested_first_ms INTEGER,
    requested_last_ms INTEGER,
    not_before_ms INTEGER,
    stop_reason TEXT,
    continuation_reason TEXT,
    PRIMARY KEY (target_id, kind),
    FOREIGN KEY (target_id, kind, running_generation, run_id)
        REFERENCES sync_run(target_id, kind, generation, run_id),
    CHECK (requested_generation >= observed_generation
           AND observed_generation >= completed_generation AND completed_generation >= 0),
    CHECK ((run_id IS NULL) = (running_generation IS NULL)),
    CHECK (running_generation IS NULL OR
           (running_generation > completed_generation AND running_generation <= requested_generation)),
    CHECK ((pending_first_ms IS NULL) = (pending_last_ms IS NULL)),
    CHECK (pending_first_ms IS NULL OR pending_last_ms >= pending_first_ms),
    CHECK ((requested_first_ms IS NULL) = (requested_last_ms IS NULL)),
    CHECK (requested_first_ms IS NULL OR requested_last_ms >= requested_first_ms)
) STRICT;

CREATE TABLE sync_run (
    run_id TEXT PRIMARY KEY,
    target_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    generation INTEGER NOT NULL CHECK (generation > 0),
    worker_epoch TEXT NOT NULL,
    command TEXT NOT NULL CHECK (command IN ('preview', 'apply', 'recover', 'full')),
    queued_first_ms INTEGER,
    queued_last_ms INTEGER,
    started_ms INTEGER NOT NULL,
    finished_ms INTEGER,
    result TEXT,
    plan_digest TEXT,
    diagnostic TEXT,
    exit_code INTEGER,
    FOREIGN KEY (target_id, kind) REFERENCES request_lane,
    UNIQUE (target_id, kind, generation, run_id),
    UNIQUE (target_id, run_id),
    CHECK ((kind = 'full') = (command = 'full')),
    CHECK ((finished_ms IS NULL) = (result IS NULL)),
    CHECK (finished_ms IS NULL OR finished_ms >= started_ms),
    CHECK ((queued_first_ms IS NULL) = (queued_last_ms IS NULL)),
    CHECK (queued_first_ms IS NULL OR queued_last_ms >= queued_first_ms)
) STRICT;
CREATE UNIQUE INDEX one_live_run ON sync_run(target_id) WHERE finished_ms IS NULL;
CREATE INDEX run_history ON sync_run(target_id, started_ms);

CREATE TABLE request_key (
    source_namespace TEXT NOT NULL,
    key_digest TEXT NOT NULL,
    first_seen_ms INTEGER NOT NULL,
    expires_ms INTEGER NOT NULL CHECK (expires_ms > first_seen_ms),
    target_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    generation INTEGER NOT NULL CHECK (generation > 0),
    PRIMARY KEY (source_namespace, key_digest),
    FOREIGN KEY (target_id, kind) REFERENCES request_lane
) STRICT;
CREATE INDEX request_key_expiry ON request_key(expires_ms);

CREATE TABLE service_delay (
    scope_key TEXT PRIMARY KEY,
    service TEXT NOT NULL CHECK (service IN ('notion', 'todoist')),
    not_before_ms INTEGER,
    restart_wait_ms INTEGER CHECK (restart_wait_ms >= 0),
    reason TEXT NOT NULL,
    source_run_id TEXT REFERENCES sync_run,
    observer_epoch TEXT NOT NULL
) STRICT;

CREATE TABLE plan_review (
    review_id TEXT PRIMARY KEY,
    target_id TEXT NOT NULL,
    preview_run_id TEXT NOT NULL UNIQUE,
    generation INTEGER NOT NULL CHECK (generation > 0),
    purpose TEXT NOT NULL CHECK (purpose IN ('normal', 'recovery')),
    plan_hash TEXT NOT NULL,
    config_revision TEXT NOT NULL,
    state_fingerprint TEXT NOT NULL,
    policy_revision TEXT,
    expires_ms INTEGER NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('waiting','approved','consumed','invalidated')),
    approver TEXT,
    consumed_run_id TEXT,
    FOREIGN KEY (target_id, preview_run_id) REFERENCES sync_run(target_id, run_id),
    FOREIGN KEY (target_id, consumed_run_id) REFERENCES sync_run(target_id, run_id),
    CHECK ((status = 'consumed') = (consumed_run_id IS NOT NULL)),
    CHECK (status NOT IN ('approved','consumed') OR approver IS NOT NULL)
) STRICT;

CREATE TABLE budget_slot (
    target_id TEXT NOT NULL,
    run_id TEXT NOT NULL,
    slot INTEGER NOT NULL CHECK (slot >= 0),
    operation_kind TEXT NOT NULL CHECK (operation_kind IN
        ('create','update','complete_todoist','complete_notion',
         'initialize_baseline','update_baseline','revoke_label')),
    action_fingerprint TEXT NOT NULL,
    intent_uuid TEXT,
    reserved_ms INTEGER NOT NULL,
    effect_upper_ms INTEGER,
    status TEXT NOT NULL CHECK (status IN
        ('reserved','may_have_effect','charged','released_no_effect')),
    PRIMARY KEY (run_id, slot),
    FOREIGN KEY (target_id, run_id) REFERENCES sync_run(target_id, run_id),
    UNIQUE (run_id, operation_kind, action_fingerprint),
    CHECK ((status = 'charged') = (effect_upper_ms IS NOT NULL)),
    CHECK (effect_upper_ms IS NULL OR effect_upper_ms >= reserved_ms)
) STRICT;
CREATE UNIQUE INDEX slot_intent_uuid ON budget_slot(target_id, intent_uuid)
    WHERE intent_uuid IS NOT NULL;
CREATE INDEX budget_usage ON budget_slot(target_id, operation_kind, status, effect_upper_ms);
```

`requested_first/last` は未収束区間の最古受理と直近受理の監視用。途中で処理済みを進める場合は次に未処理の窓の時刻へ移す。正確な時刻を復元できない場合は旧区間の最古時刻を下限として表示する。`pending_first/last` はまだ通常プレビューまたは全件確認に確保されていない新規入力の集約窓。確保時に `sync_run.queued_*` へ移す。適用・復旧の確保では新着の窓を移さない。`not_before_ms` は lane の延期、`service_delay` は複数 lane が共有する API の下限。`restart_wait_ms` は UTC を信頼できない再起動時に使う、記録時点の保守的な残り時間。期間自体が不明な停止では null とし、管理者の確認を要する。Notion は当面ワークスペース全体、Todoist はアカウント全体を保守的な範囲とする。

DB 制約に加え、トランザクション内で run の対象・種別・世代・epoch・未終了、レビューとプレビューの一致、設定の世代、スロット状態の遷移、後続要求の窓を検証する。世代が整数上限に近づいた場合は停止し、運用移行を行う。発行済み世代をゼロへ巻き戻さない。履歴とキーは参照中のものを除き期限管理する。承認・予算・未確定 run の証跡は一般履歴の削除や DB サイズ削減の対象から外す。DDL の `stopped_reason` 等は固定診断を使い、自由入力は格納しない。

## 3. ローカル IPC とコミット境界

Ubuntu で Unix domain stream socket を使う候補。受付 socket は受信 UID のグループに限定し、接続の OS peer credential を照合する。管理 socket は管理グループに限定し、受信 UID から接続できない。LMS の確定通知には個別の受理権限を割り当てる。OS 固有の peer 認証は合成 IPC と分離し、Windows/macOS の DB 試験はローカルの承認済み fixture の輸送で行う。

- 受付は 1 接続につき 1 メッセージ、固定バージョンと長さ付き JSON。候補上限 4 KiB。長さはボディを確保する前に検査する。メッセージは `schema_version`、`source_alias`、検証済み重複キー（固定長 digest 最大 2 個）に限定。信頼済み peer と登録済み alias から対象と lane を決める。経過時刻、CLI 引数、操作種類、承認、URL、LMS 開始権は受付メッセージから受け取らない。
- 管理の候補は `request_normal`、`request_full`、`status`、`review_approve`、`review_revoke`、`pause`、`resume`、手動 `recover` の受付。管理操作も対象と許可範囲を確認する。手動同期を求めるだけの権限に適用・復旧・停止解除を付与しない。定期・起動時入力はスケジューラー自身が enqueue する。
- 成功返信は `accepted` または `duplicate`（記録した世代を返せる）。拒否は `forbidden`、`invalid`、`unsupported_version`、`temporarily_unavailable` 等の固定種別。受信側は DB 一時障害を正規配送に対して再送可能な HTTP 失敗へ対応付ける。詳細は [公開設計](WEBHOOK-DEPLOYMENT-DESIGN.md)。
- キーはプロバイダー／購読・アプリ経路と用途別に区画化する。Todoist の ID と検証済み本文のダイジェストを同時に調べる。いずれかが同じ受付を指す場合は同じ世代を返し、別受付と衝突する場合は拒否・通知する。新規の場合だけ、同じトランザクションでキー登録と世代増加を行う。タイマーは予定枠のキー、手動は要求ごとのキー、起動時は管理した起動 ID を使う。生本文は受信器のメモリ内に限る。
- 保存上限に達した場合、期限切れで時刻が信頼できるキーのみ掃除する。保持中のキーを追い出して受付を成功させない。正規イベントの受付失敗は監視し、次回ポーリングまたは起動時に再照合する。

| トランザクション | 記録する内容 |
| --- | --- |
| 受付 | `BEGIN IMMEDIATE` → 重複と容量と許可を確認 → 新規なら世代加算、窓更新と受理キー INSERT → COMMIT → IPC 成功 → HTTP 200。SQLite 接続中に HTTP 応答や CLI の終了を待たない。 |
| 確保 | `BEGIN IMMEDIATE` → 実行可能条件と対象の live run なしを確認 → run INSERT、lane に run と世代を設定 → 対象の窓のみ移動 → COMMIT。適用時は確認済み世代・期限・決裁者・設定を照合し、承認の 1 回消費と予約を対応付ける。 |
| 観測／完了 | 現在の run ID・epoch・世代一致を条件に結果と lane を更新。正しいプレビューなら observed を最大で run の世代まで進める。完了条件を満たした場合だけ completed も進める。延期、継続、レビュー、監査を同じトランザクションで記録。run と lane の実行ポインタを同時に解除する。 |
| 失敗 | CLI を回収した上で、未成功の観測の窓を新着窓に戻す。時刻は最小・最大で合成。復旧・承認・429 の状態を記録し、書き込み後に状況が不明なら予約を残す。不一致であれば更新 0 件として無視・監査する。 |

書き込みの複数 DB に跨る境界は [累積会計の仕様案](UNATTENDED-SYNC-DESIGN.md) に従う。IPC が失われても、受付の冪等性と、元の意図による復旧を使う。

## 4. スケジューラーと時計

| 項目 | 詳細設計候補 |
| --- | --- |
| 通常の受付窓 | 暫定の 15〜60 秒から末尾 **30 秒**、先頭からの最大待ち **120 秒**を試験候補とする。`eligible = min(last + 30s, first + 120s)`。Notion のイベント集約約 1 分、短時間の LMS 一括作成と自己更新、待ち時間の上限を考慮した。受付時刻は DB が付ける。手動・定期・起動時は準備済み要求として窓を短縮可。429、排他、停止、承認待ち、稼働中の予定は優先する。 |
| 定期・起動 | 暫定 1 時間の補助周期を安定した UTC スロットで繰り返す。停止中の経過スロットは起動時の 1 件に集約。全件確認は暫定日次、候補時刻は利用者の活動が少ない時間（例 03:00 JST）。日次の未実行枠は 1 件まで持ち越す。観測候補だけでも CLI を起動した回数を測る。 |
| single-flight・優先順 | 対象ごとに同時起動 1 件。初期は単一対象、日次の全件確認が待っていなければ通常を優先。全件確認の期限到来後は通常 1 サイクルを上限に優先し、未完了の人の承認待ちで全件確認を妨げない。通常 apply 中は全件確認で割り込まない。手動復旧に進む場合も実行枠を取得する。 |
| 実行中の通知 | 新着は別の集約窓を作る。適用の承認は直前に観測した世代に結び付く。承認後・適用中の新着は消化されず、次の dry-run で確認する。新着のみを理由に書き込みを強行・中断しない。 |
| 継続・連続上限 | `LocalState` 終了、`Deferred`、作成後・隔離後の再プレビューを永続的に残す。候補は通常 CLI **3 起動／15 分**（preview/apply を含む）。超過したとき最古の起動から 15 分まで通常 lane を止める。適用の進捗は保存し、期限切れの承認は取り直す。利用者が同じボタンを押しても上限をリセットしない。これは通信量と連続起動の候補で、書き込み上限は別。 |
| 429・一時障害 | `rate_limits[]` を優先し、サービスの明示秒数を受領後の時刻に加えて永続化する。全件確認の既知の上位フィールドも検証する。UI・定期・起動時・手動復旧とも最大の下限まで待つ。指示がない場合は 60 秒から指数増加、15 分まで＋正のジッターを候補とする。明示された `Retry-After` は短縮しない。`notion_request_blocked` は管理者対応へ。 |
| 保留と停止 | 恒久 Held、繰り返す同じ `LocalState`／失効、上限超過、資格情報・状態不整合は即時連鎖を停止し、理由と回数を通知する。許可された低頻度の読み取りで再評価し、停止解除・無人書き込み再開には管理規則を適用する。 |
| LMS との競合 | LMS 取得は管理者の別経路。VPN をホスト全体に適用する場合は、接続前に通常・全件の子プロセスが止まったことを確認し、DNS・出口復帰まで実行を延期する。LMS の Notion 書き込みがまとまったバッチは、完了後 enqueue する。独立経路の場合も既知の LMS 書き込み区間との重複は協調延期を推奨し、外部変更はエンジンの照合で止める。受付は経路が生きていれば継続。 |
| 起動時 | 候補となる前の CLI を一掃または隔離し、DB・版・epoch・復元マーカー・時計を確認。古い run を中断として記録して窓を回収。変更があり得る場合はローカル `--status` と最新プレビューへ進め、結果不明の適用は承認待ち。429 の永続期限と停止フラグは起動時にも有効。 |

経過時間の判定に稼働中の単調時計を使い、UTC 期限を再起動用に保存する。boot ID と最後の確認済み時刻・単調経過を保存し、壁時計の前進／後退、boot の切り替え、時刻同期未確認を検出したら、期限を早める処理、キー削除、累積枠の解放を停止する。再起動を跨ぐ時刻を確認できなければ、既知の残り待ち時間を保存した値以上で単調時計に再設定するか、運用者確認を待つ。受理時刻は逆転させず、実際の現在時刻と分離して記録する。補助周期の予定は過去分を多重再生しない。既知の `Retry-After` を短縮しない。

## 5. 現行 CLI の出力と遷移

実装ではコマンド種別ごとに JSON `version: 2`、終了コード、既知の `status`・`phase`、必要フィールドと型、計画の対象、出力件数の整合を検証する。出力は最大サイズと時間を制限し、同時にパイプを排出する。未知の診断・不整合・部分 JSON・子の終了シグナル、書き込み状態を確定できない組合せは保留・停止・通知。CLI の v2 は詳細フィールドの直列化が混在するため、Rust の型・実際の JSON fixture をテスト基準にする。 `--show-plan` の出力は承認用の一時表示に限る。 [CLI 実装](../src/cli/todoist.rs) · [結果型](../src/todoist_sync/integrated/execution.rs) · [CLI 契約](TODOIST-SYNC-CLI.md)

| 現行の信号 | 遷移と世代 |
| --- | --- |
| dry-run の `preview`／0、`phase=unchanged` | 必須フィールドが揃い、未解決、Deferred、Held/held_fields、矛盾、停止、未処理のローカル作業がなく、対象・読み取りが正常なら observed と completed を更新。`dormant` は通常観測の正常分類。`skipped` は既知の管理対象外のみ終端とし、新しい理由は確認する。 |
| dry-run の `new_writes`／`local_state` | observed を進め、承認待ち。安全上限は現行どおり段階別。閾値超過・承認不足・Writer の不整合は停止理由を記録。適用後に `local_state` が続く場合は新しい計画を確認する。 |
| dry-run の `recovery`、`selected_recovery`、`pending_by_state`、`isolation` | 観測を記録し、復旧待ち。読み戻しのみの候補も管理者へ。現行は隔離下の独立操作を手動承認できる場合がある。初期の自動経路は対象の通常書き込みを保留する。 |
| apply の `succeeded`／`unchanged`（0） | この段階の結果を記録。結果に問題がなくてもまず fresh preview が必要。`repreview_required`、`counts.deferred`、`not_executed` があれば継続し、未適用候補を残す。確認済みハッシュだけで次の適用を認めない。 |
| `partial`（3）、`outcome_unknown`（5）、`readback_pending`、`state_write_failed`、`counts.pending` | 操作単位の `operations[].status/uuid/remote_acknowledged/baseline_confirmed` で進捗を扱う。結果不明・未解決を優先して復旧待ち。確定済み以外は成功に数えない。部分で意図が残らず未実施の処理が既知なら再プレビュー。両者とも世代を完了にしない。 |
| Held／`needs_review`（6）、`recovery_held` | 保留で止め、現在計画と理由を提示。恒久保留では低頻度の観測に落とす。 |
| `plan_hash_mismatch`、`plan_changed`（2、途中なら 3 の場合もある） | `IntegratedBlock::PlanChanged` は主に `plan_hash_mismatch` へ写る。古い承認を失効し、最新プレビュー。部分状態を先に扱う。 |
| `approval_missing`、`approval_stale`、`approval_denied`、`notion_completion_writer_missing`、`restore_stop` | 停止／承認待ち。停止マーカーは dry-run が 0 でも優先。復元・保護の解除を受付側で操作しない。 |
| `target_busy`（4）、読み取り等の `failed`（1）、制限類（2/3/5） | 競合は実行主体を確認。429 は本文の既知のサービス診断と永続期限で分類し、結果不明時は復旧待ちが優先。汎用の読み取りエラーから認証・通信を勝手に決めず、分類できない定期再試行は停止する。 |
| 全件確認の `consistent`（0）、`needs_review`（6）、`incomplete`（2） | `observation=full`、`complete=true`、未読と失敗が 0、結果件数が整合したときだけ full lane を処理済みにする。異常があれば別途通知。 `incomplete`／`complete=false` は `error=null` の場合もあり成功扱いしない。ハッシュは常に null。 |

CLI の出力レベルで書き込み無しを証明できないときは、終了コードによって予約を返さない。汎用エラーが `rate_limits` に具体的な診断を持つ場合は、それも同時に保存する。受信データは CLI の引数に渡さない。

## 6. 競合と不変条件

| ケース | 状態遷移と確認条件 |
| --- | --- |
| 受付と開始が同時 | requested=10 の確保と受理 11 はどちらかが先に COMMIT。受理が先なら 11 を確保し得る。確保が先なら running=10、pending 窓に 11 が残る。実行対象の世代は開始後に増やさない。 |
| 実行中／完了直前に追加 | running=10 の乾式観測が未適用を発見し 11 を受理すると observed=10、completed は以前の値、requested=11。世代 10 が収束した結果と 11 の受付が逆順でも completed≤10。観測だけで未適用を消化しない。 |
| 古い worker の報告 | 旧 run A の報告を、新 run B／別 worker epoch 起動後に受け取っても変更 0 件。重複プロセスは live run の一意制約と監督によって排除する。 |
| 親が終了、CLI が残る | 実行権を TTL・PID の存在判定だけで移譲しない。Ubuntu は同一 systemd unit の cgroup に子・孫を残し、停止時に回収、cgroup が空であることを確認してから新しい worker が確保する。処理済みと判断する証拠は DB に記録された結果。Writer lock は最後まで使う。 |
| SQLite COMMIT 後、HTTP 200 前に異常終了 | 同じ通知を再受領すると重複キーの世代を引き当てる。COMMIT 前ならロールバックして次の配送で新規受理。本文保存は不要。 |
| CLI 終了後、DB の結果更新前に異常終了 | run を中断扱いにし、プレビュー未確定なら受付窓を戻す。apply／recover の場合はハッシュ・承認を使い回さず、意図・累積予約を参照し、最新観測と手動判断で復旧する。 |
| バックアップと復元 | SQLite の一貫したバックアップ機構で取得し、世代と監査を整合させる。運用復元は受付・起動を停止し、CLI を回収してから行う。DB の外に root 管理の導入 epoch／復元マーカーを持ち、コピー復元・DB 消失・StateStore の指紋差は再承認まで書き込みを停止。履歴が後退する復元は世代を新 epoch として開始し、キーが消えた分は再照合で補う。累積の巻き戻りは [無人実行設計](UNATTENDED-SYNC-DESIGN.md) の復元手順に従う。 |
| 時計が変わる | 古い時刻の ACK や遠隔イベントの時刻で世代を巻き戻さない。時計の前進で延期・予約・重複キーを解放せず、後退で発行済み時刻を減らさない。 |
| ディスク満杯、SQLite I/O エラー | 受付は成功を返さない。書き込みの予約・送信許可の保存ができない場合は送信しない。送信後の障害は不明状態とし、容量回復後に最新状態を調査。未確定 run を勝手に消さない。 |

## 7. 合成試験と確認基準

- 独立した一時 SQLite とテスト時計で入出力を並行化し、実行開始・観測記録・完了の前後、順不同、連投、重複、スケジュール枠の再投入を決定的に試験する。SQL 制約の拒否、上限、異なる対象の分離、旧世代からの結果更新 0 件を検証する。
- 合成 CLI と pipe で終了コード全種、JSON の版変更、未知診断、欠落、巨大出力、終了途中の切断、`complete=false` かつ `error=null` を試す。 `local_state`、`Deferred`、承認待ち、結果不明、復旧、全件確認の starvation と 429 の再起動跨ぎを試験する。
- 二つの OS プロセスで COMMIT 直前・直後・ACK 直前・CLI 子の終了直後に強制終了する。Ubuntu の cgroup／OS peer 資格・socket ACL・時計同期・ディスク障害・バックアップ復元は Phase 5 の別検証とする。StateStore の現行障害試験を維持する。
- 成功基準は受付済み要求の消失 0、異なる対象への操作 0、古い worker の反映 0、観測だけで候補を消化する例 0、意図・未確定予約の不正な解放 0。実装の試験データは合成 ID と一時領域に限定する。
