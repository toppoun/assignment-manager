# Todoist 統合同期 CLI

指定した Notion 課題データソースと個人用 Todoist プロジェクトを対象とする手動同期です。CLI では作成・更新、完了の両方向、基準更新、復旧を同じ計画で扱います。大学 LMS、VPN、ブラウザ、LMS 用の状態 DB は不要です。

## 設定

`--config` に Todoist 同期専用の JSON を指定します。この例の ID はすべて合成値です。

```json
{
  "notion": {
    "assignments_data_source_id": "00000000-0000-4000-8000-000000000001",
    "courses_data_source_id": "00000000-0000-4000-8000-000000000003",
    "properties": {
      "title": "title",
      "deadline": "synthetic_due",
      "course": "synthetic_course",
      "submission_url": "synthetic_url",
      "sync_key": "synthetic_sync",
      "source": "synthetic_source"
    }
  },
  "assignment_read_properties": {
    "status": "synthetic_status",
    "priority": "synthetic_priority",
    "notes": "synthetic_notes",
    "completed_status_ids": ["synthetic_done"],
    "incomplete_status_ids": ["synthetic_open"]
  },
  "notion_reader_bot_id": "00000000-0000-4000-8000-000000000010",
  "notion_completion_writer": {
    "bot_id": "00000000-0000-4000-8000-000000000011",
    "parent_database_id": "00000000-0000-4000-8000-000000000002",
    "complete_option_id": "synthetic_done"
  },
  "todoist_account_id": "SyntheticAccount",
  "todoist_project_id": "SyntheticProject",
  "state_directory": "synthetic-todoist-state",
  "limits": { "create": 2, "update": 2 },
  "completion_limits": { "to_todoist": 1, "to_notion": 1 },
  "directions": { "metadata": true, "to_todoist": false, "to_notion": false },
  "mapping": {
    "priority_by_option_id": { "synthetic_high": 4 },
    "allow_due_clear": false
  },
  "full_observation": {
    "todoist_interval_ms": 200,
    "max_todoist_requests": 10000,
    "max_notion_requests": 1000,
    "deadline_seconds": 3600
  },
  "budget": { "create": 1, "update": 2 }
}
```

相対の保存先は設定ファイルの親から解決します。旧設定はローカルのステータス確認と移行に使えます。オンライン操作と Reader の登録には、明示した `notion_reader_bot_id` が必要です。省略時の方向はメタデータ有効、完了は両方向無効、完了上限は両方向0件です。完了方向を有効にする構成にはその方向の正の上限と、完了・未完了それぞれの選択肢 ID が必要です。Notion 方向には別ボットの Writer 設定も必要です。`complete_option_id` は `completed_status_ids` のいずれかを指定します。実際の Notion スキーマと対象の親 DB は読み取り時に照合します。

`budget` は省略できます（[処理予算](#安全上限と処理予算)）。

タイトルには解決済み授業が一つの場合に授業名を付けます。手動ラベル・説明を保持し、管理する説明は Notion リンクのみに限定します。メモと提出URLは転送しません。

### 授業ラベルの所有権

授業ラベルは Notion を正とし、手動ラベルは利用者のものとして扱います。アプリは自分が付けて読み戻しで確認した授業ラベルだけを所有します。所有するラベルをタスクから外し、Notion の授業が残っている場合、プレビューは `local_state` になります。`metadata` 承認による適用は所有権の記録を取り消すだけで、次のプレビューと承認で同じ授業ラベルを付け直します。取り消した後に利用者が同じ名前を付けた場合は所有権を取り直さず、`ambiguous_label_ownership` で保留します。授業ラベルを恒久的に外すには Notion で授業の関連を変更します。取り消しの適用と付け直しは合成テストで確認し、実環境では取り消し前の dry-run の観察までです。[挙動と確認範囲](TODOIST-OWNERSHIP-VERIFICATION.md#4-管理ラベルの所有権合成テスト)

## 資格情報、初期化、移行

端末から登録コマンドを実行します。Windows Credential Manager または macOS Keychain に保存します。入力は非表示で、登録前に実際の Notion ボット ID または Todoist アカウント ID を確認します。既存 Reader の保存先は同じデータソース単位で引き続き使用できます。Completion Writer は同期対象の組に紐づく専用エントリーを使い、LMS Writer とは独立しています。トークンは設定ファイルや引数に書きません。

```powershell
assignment-manager --config .\todoist.synthetic.json sync todoist --set-notion-reader
assignment-manager --config .\todoist.synthetic.json credentials set todoist
assignment-manager --config .\todoist.synthetic.json credentials set notion-completion-writer
assignment-manager --config .\todoist.synthetic.json sync todoist --initialize
assignment-manager --config .\todoist.synthetic.json sync todoist --status
```

Completion Writer の登録は Notion 完了に使う場合に行います。ステータスと移行はローカル操作です。初期化は Reader と Todoist で対象を確認し、新規 v2 DB を作成します。既存 v1 DB はバックアップ後に、次のコマンドで明示的に移行します。

```powershell
assignment-manager --config .\todoist.synthetic.json sync todoist --status
assignment-manager --config .\todoist.synthetic.json sync todoist --migrate-state
assignment-manager --config .\todoist.synthetic.json sync todoist --status
```

移行時に対象と旧スキーマを表示し、Writer ロックの下で既存の移行処理を実行します。紐付け、管理値、未解決操作を保持します。既存紐付けの完了基準は Missing から始まります。v1 の status は移行要求を返し、dry-run や apply から移行することはありません。未知のスキーマは拒否します。バックアップと異常終了時の取り扱いは [状態のバックアップと復旧](TODOIST-STATE-RECOVERY.md) を参照してください。

## 方向別承認

| `--scope` | 操作 |
|---|---|
| metadata | Todoist 作成・更新とローカルのラベル所有権更新 |
| complete-todoist | Notion から Todoist への完了 |
| complete-notion | Todoist から Notion への完了 |
| recover-metadata | Todoist 作成・更新の未解決操作の復旧 |
| recover-todoist | Todoist 完了の未解決操作の復旧 |
| recover-notion | Notion 完了の未解決操作の復旧 |

```powershell
assignment-manager --config .\todoist.synthetic.json sync todoist --enable-writes --scope metadata
assignment-manager --config .\todoist.synthetic.json sync todoist --enable-writes --scope recover-metadata
assignment-manager --config .\todoist.synthetic.json sync todoist --disable-writes --scope recover-metadata
assignment-manager --config .\todoist.synthetic.json sync todoist --disable-writes
```

有効化は対話端末で対象、認証主体、上限を確認し、`ENABLE` と入力します。`--enable-writes` の範囲省略は metadata、`--disable-writes` の範囲省略は全範囲です。設定の方向が無効な場合、その方向を承認または復旧送信できません。

承認は `todoist-write-approval.v2.json` に保存します。各範囲と承認時刻を記録し、対象、認証主体、ポリシー、上限、方向、安全条件、DB の正規パスと作成時刻に結び付けます。有効化、失効、適用は同じ Writer ロックを使います。適用時には最新の承認をロック内で確認します。旧 v1 承認は stale として表示し、権限として使用しません。設定や保存先を変更した場合も必要な範囲を再承認します。

## 保存済み意図を調べる

```powershell
assignment-manager --config .\todoist.synthetic.json sync todoist --status --intent 00000000-0000-4000-8000-000000000011 --human
```

`--status --intent UUID` は指定された意図のローカル記録を読みます。UUID は小文字のハイフン付き形式です。操作種別、状態、Notion ページ ID、保存済みの Todoist タスク ID、初回送信可能時刻、成功受領時刻、再送期限、紐付けの一致、未解決かどうかを確認できます。再送期限は Todoist 操作の初回送信可能時刻から13日後です。期限を表示していても、`replay_eligibility` が `state_disallows_replay` なら状態が再送を禁止しています。Notion の完了操作には再送期限がありません。

対応する復旧承認の範囲とローカルでの照合結果を `recovery_scope` と `recovery_approval` に表示します。通常・復旧ポリシーの現行版と、完了意図に保存された承認版も表示します。資格情報を読み込まず、API に接続せず、Writer ロックを取得せずに DB と承認を読み取ります。課題本文や送信ペイロード、API 応答の生データは出力しません。

ローカル記録の照合と、現在のリモート状態を使う復旧判断は別の手順です。最新の保留理由、復旧候補、隔離範囲は `--dry-run --show-plan` で確認します。未解決意図の UUID は `entries[].operation.recover.uuid` にあります。

| 診断 | 意味 |
|---|---|
| `intent_uuid_invalid` / `intent_not_found` | UUID の形式が不正、または指定 UUID の記録が見つからない |
| `state_missing` / `scope_mismatch` | DB がない、または設定と DB の対象が一致しない |
| `state_invalid` / `state_version_unsupported` / `state_migration_required` | DB が破損、スキーマ未対応、または明示移行が必要 |
| `state_journal_recovery_required` | SQLite がロールバックを必要とする |

## プレビュー、適用、復旧

```powershell
assignment-manager --config .\todoist.synthetic.json sync todoist --dry-run
assignment-manager --config .\todoist.synthetic.json sync todoist --dry-run --show-plan --human
assignment-manager --config .\todoist.synthetic.json sync todoist --apply --expect-plan-hash $reviewedPlanHash
assignment-manager --config .\todoist.synthetic.json sync todoist --recover --expect-plan-hash $reviewedRecoveryHash
```

プレビューは読み取り専用です。実行段階、候補数、基準、保留、未解決操作、上限、必要な承認と不足、適用可否を表示します。`--show-plan` は単独でも指定でき、変更前後や復旧意図の詳細を表示します。手動説明や認証を含み得る URL は表示から省きます。ステータス・メタデータだけのプレビューに Completion Writer の資格情報は不要です。Writer が必要な場合は不足やボット不一致を表示し、その段階の書き込みを拒否します。

確認した `todoist-integrated-v7` ハッシュの完全な値を渡します。以前の版の `todoist-integrated-v5`・`todoist-integrated-v6` は `plan_hash_version_unsupported`（`blocked`、終了コード2）で拒否し、通信しません。この拒否は、復元の停止中（`restore_pending`）の判定より先に行います。それより古い版は引数エラーになります。適用時は Writer ロック下で最新状態から未解決意図、隔離範囲、通常計画を再計算します。ハッシュが異なる場合は再プレビューが必要です。基準状態だけの更新にも確認済みハッシュを使用します。通常承認は `integrated-sync-v5`、方向別の復旧承認は `integrated-sync-v2` で照合します。以前の通常承認（v3・v4）は `stale` になり、書き込みは `approval_stale` で止まるため、[版の更新](#版の更新と旧版への戻し方)の手順で許可し直します。復旧承認はそのまま使えます。

復旧、ローカル基準・所有権更新、新規書き込みの順に段階を選びます。復旧候補は現在の観測で確定できる読み戻し、初回送信が可能な `prepared`、条件を満たした再送の順に選び、同順位ではページ ID 順とします。対象単位で確認できない候補は `recovery` に理由を表示します。選んだ `selected_recovery` に必要な承認は `required_approvals` と `missing_approvals` で確認できます。選択済みの復旧が承認不足、上限超過、前提の変化で停止した場合は再プレビューが必要です。一方だけの再オープンは保留になります。

実行可能な復旧がない場合、`isolation` に未解決意図、保護するページとタスクの階層、新規作成の制限、全体停止理由を表示します。`--apply` でレビュー済みの独立した通常操作を適用できます。`isolation.blocked_operations` には隔離で保留した通常操作の種別と理由を表示します。通常計画の上限は実行可と判定された操作の全件に適用します。複数操作の途中に保護範囲や保留意図が変化した場合は停止します。

復旧段階の `recovery_sends` は選ばれた1件の書き込み消費数で、読み戻しは0件、初回送信や再送は1件です。該当種別の上限が0なら送信を拒否します。未選択の候補と背景計画は復旧の上限に加算しません。背景計画の件数と上限超過は引き続き表示し、新規書き込み段階では通常計画全体に従来の上限を適用します。

ローカル段階（`local_state`）は、所有ラベルの取り消しの件数だけを安全上限（`limits.update`）で判定します。新規書き込みの候補が上限を超えていても、取り消しが上限内なら実行できます（[安全上限と処理予算](#安全上限と処理予算)）。

`--recover` は復旧段階専用で、`--apply` でも復旧を実行できます。1回につき最大1件を扱い、その結果を反映した計画を改めて確認できるようにします。`repreview_required` が true なら次の操作前に新しいプレビューを取ります。復旧上限は1回の実行に適用されるため、定期実行に組み込む場合は実行周期内の累積書き込みにも別途上限が必要です。

## 流量制限と遮断

HTTP の再試行の回数と待ち時間は次のとおりで、この版でも変えていません。

| サービス | 429 の再試行 |
|---|---|
| Todoist | 読み取りは最大3回。待ちは 50ms・100ms と `Retry-After` の大きい方。5秒を超える指定は待たずに終了（短くして再試行はしない）。送信（`/sync` のコマンド）は再試行しない |
| Notion | 読み取りは最大3回。60秒を超える指定は待たずに終了。`529` も同じ扱い。書き込みは再試行しない |
| Notion の `public_api_request_blocked` | 429 の本文の `additional_data.rate_limit_reason` がこの値のときは**再試行しない**。本文は先頭 16KiB を上限にこの項目だけを読み、保存も出力もしない。理由がない、未知の値、解析できない、上限を超える、本文が要求の timeout 内に届かない場合は通常の 429 |

遮断の応答に `Retry-After` があっても待ちません。指定の時間が過ぎるまで、同じクライアントの後続の要求は送らずに遮断として失敗させます（早くも送りません）。

再試行の後にも 429 が残ると、その時点で読み取りを打ち切ります。**429 を削除・消失・移動とは扱いません。** ほかの失敗（5xx、タイムアウトなど）は、これまでどおりその紐付けだけを保留にします。

| 時点 | 扱い |
|---|---|
| dry-run・apply の最初の確認 | 打ち切る。計画もハッシュも出さず、書き込まない。`blocked`（2） |
| 2件目以降の書き込みの直前の確認 | 打ち切る。確定した操作は残し、残りは `not_executed`。`partial`（3） |
| 書き込みの送信 | Todoist の 429 は結果不明（`outcome_unknown`、5）。Notion の完了の書き込みは、通常の 429 は拒否（これまでどおり）、**`public_api_request_blocked` は未適用と断定できないので結果不明** |
| 書き込み後の読み戻し | 意図を残す（`readback_pending`、`partial`） |
| 作成後の基準のための確認 | 打ち切る。基準は次の周期で初期化する |
| 復旧の確認 | 打ち切る。復旧の判断（読み戻し、初回送信、再送）をせず、意図の状態も変えない |

この結果不明の扱いは Todoist 同期の完了の書き込みだけです。大学の課題を Notion に作る同期（LMS 同期）は、[以前の 429 の扱い](NOTION-SYNC-PHASE-3C.md#障害からの復旧)のままです。

流量制限を理由にした自動の再送はありません。意図の UUID、元の内容、承認、再送の期限は変わりません。遮断された Notion の完了の意図は、ページが完了になっていれば次の復旧で読み戻して確定します。完了になっていなければ自動では再送せず、手動の確認が必要です。

| `error` | `status` / 終了コード |
|---|---|
| `todoist_rate_limited` / `notion_rate_limited` / `notion_request_blocked` | `blocked` / 2。確定した書き込みがあれば `partial` / 3、結果不明があれば `outcome_unknown` / 5 |

以前は、確認中の 429 の `error` は `todoist_read_failed` / `notion_read_failed`（`failed`、1）でした。

`--dry-run`、`--full-observation`、`--apply`、`--recover`、`--initialize`、`--enable-writes` で、**解消していない**流量制限があるときだけ、次の項目を出力に加えます。再試行で解消した制限と、その後に操作が確定した場合の以前の制限は含みません。

| 項目 | 意味 |
|---|---|
| `rate_limited_service` | `todoist`、`notion`、両方なら `multiple` |
| `rate_limit_reason` | そのサービスの `todoist_rate_limited`、`notion_rate_limited`、`notion_request_blocked`。`multiple` では `null` |
| `retry_after_seconds` | そのサービスが最後の応答で求めた秒数（端数は切り上げ）。指定なし・読めない値・`multiple` では `null` |
| `rate_limits` | サービスごとの `service`、`reason`、`retry_after_seconds`。値はサービスをまたいで混ぜない |

`error` は停止した直接の原因です。送信の後の読み戻しの失敗のように、`error` が `operation_needs_recovery` や `operation_unconfirmed` で、流量制限が上の項目にだけ現れることがあります。`retry_after_seconds` は報告だけで、製品は次の実行を待ったり予約したりしません（定期実行は Phase 4 以降）。`529` は流量制限に数えません。

## 安全上限と処理予算

### 安全上限

`limits.create`・`limits.update`・`completion_limits.to_todoist`・`completion_limits.to_notion` とプロジェクトの容量は安全上限です。上限は**処理予算で選ぶ前の全候補**で判定し、超えた種類が1つでもあれば新規書き込みは `limits_exceeded`（終了コード2）で止まります。処理予算で上限超過を避けることはできません。`--accept-exceeded-limits` のような上書きはありません。上限を変えて進める場合は、設定を変更し、通常の範囲を許可し直し、新しい `--dry-run` のハッシュを確認します（設定は承認の内容に含まれるので、変更すると通常の許可は `stale` になります）。

段階ごとの判定:

| 段階 | 判定 |
|---|---|
| `recovery` | 選んだ1件の送信を復旧の上限で判定（従来どおり） |
| `local_state` | 所有ラベルの取り消しの件数が `limits.update` を超えたら停止（`revocation_limit_error`）。基準の初期化・更新は数えない。新規書き込みの候補の超過では止めない |
| `new_writes` | 全候補で安全上限を判定し、超えていなければ処理予算で選ぶ |

ローカル段階でも、取り消しに必要な `metadata` の承認、ハッシュの一致、適用直前の再照合は従来どおりです。ローカル段階はリモートに書き込まず、適用後は `repreview_required: true` です。新規書き込みの候補の上限超過（`metadata_limit_errors`・`completion_limit_errors`）は、ローカル段階の出力とハッシュにも残ります。取り消し（`local_state`）と同じ授業ラベルの付け直し（次の周期の `new_writes` の更新）は別の操作で、付け直しは更新の上限と予算に数えます。1回の適用でローカル段階から未承認の新規書き込みへ進むことはありません。

### 処理予算（`budget`）

1回の適用で実行する新規書き込みの件数を、種類ごとに独立して制限します。既定では無効です。

| 項目 | 対象 | 値 |
|---|---|---|
| `budget.create` | Todoist の作成 | 省略・`null` は予算なし（従来どおり）。指定するなら 1 以上で `limits.create` 以下 |
| `budget.update` | Todoist の更新（ラベルの付け直しを含む） | 1 以上で `limits.update` 以下 |
| `budget.to_todoist` | Todoist への完了 | 1 以上で `completion_limits.to_todoist` 以下 |
| `budget.to_notion` | Notion への完了 | 1 以上で `completion_limits.to_notion` 以下 |

- **0 は不正**です（その種類を永久に実行しない設定になり、方向の無効化と重なるため）。範囲外、負数、小数、文字列、未知の項目は `configuration_invalid` で、通信しません。方向が無効で上限が0の種類には予算を指定できません。
- **境界値**: 1 は1件ずつ。安全上限と同じ値は、上限内の候補をすべて選ぶので予算なしと同じ選択になりますが、予算の値はハッシュと承認の内容に入ります。
- **選択**: 安全上限の判定の後、新規書き込みの段階でだけ選びます。種類ごとに Notion のページ ID の昇順で予算の件数まで選びます。実行の順序（計画の行の順）は変わりません。復旧段階とローカル段階には適用しません。
- **`deferred`（延期）**: 選ばれなかった候補です。`held`・`unchanged`・`confirmed` とは別に数え、承認の範囲を要求せず、実行しません。dry-run の `plan_counts.deferred` と `deferred`（ページ ID・種類・理由 `budget`）、適用結果の `counts.deferred` と状態 `deferred` に出ます。延期が残る適用は `repreview_required: true` です。
- **次の周期**: 延期した候補は、新しい `--dry-run` で選び直し、その時点のハッシュと承認を確認してから実行します。前のハッシュでは実行できません（`plan_hash_mismatch`）。
- **1回の適用の中**: 最初の確認で選んだ候補だけを実行します。書き込みが確定して予算に空きができても、延期した候補を補充しません。書き込みの直前の確認でも選択をやり直しません。外部の変更で計画が変われば停止し（`plan_hash_mismatch`）、再プレビューが必要です。流量制限や結果不明でも従来どおり止まり、結果不明の意図は次の周期の復旧段階（予算の対象外）で扱います。
- 予算の値は計画ハッシュと通常承認の内容に入ります。予算を変えると通常の3範囲の許可は `stale` になり、許可し直しが必要です。復旧の許可はそのままです。予算を無効に戻した場合も同じで、以前に予算なしの設定で許可して解除していない範囲だけが再び有効になります（ほかの設定を戻した場合と同じ）。不要な許可は `--disable-writes --scope` で解除してください。
- 永続的な範囲の許可（`--enable-writes`）は「どの種類を書いてよいか」、ハッシュは「この計画のこの選択を実行してよいか」の確認です。予算で延期した候補には、毎回の計画の確認が必要です。

## 観測の矛盾の原因（`detail_conflicts`）

個別 GET が、同じ Capture の完全なアクティブ一覧と矛盾すると、その Capture では全紐付けの子の観測が `Unknown` になり、完了の候補は `held`（`todoist_observation`）で保留されます。5E-5D で、**この矛盾の原因になったタスク ID と種類を出力に加えました**。診断情報だけで、判定・保留・要求数・承認・計画ハッシュは変わりません。

`--dry-run` と適用結果の JSON に `detail_conflicts` があります。矛盾がなければ空の配列です。

```json
"detail_conflicts":[
  {"task_id":"1111111111","kind":"listed_but_completed"},
  {"task_id":"2222222222","kind":"unlisted_but_active"}
]
```

| `kind` | 意味 |
|---|---|
| `listed_but_completed` | 一覧ではアクティブ。個別 GET では完了している（`checked` または `completed_at`） |
| `listed_but_deleted` | 一覧ではアクティブ。個別 GET では削除されている |
| `listed_without_task` | 一覧ではアクティブ。個別 GET の結果にタスクがない |
| `listed_attributes_differ` | 一覧ではアクティブ。個別 GET と ID・ユーザー・プロジェクト・親・セクション・繰り返しのどれかが食い違う |
| `listed_but_not_found` | 一覧ではアクティブ。個別 GET が 404 |
| `listed_unexpected_resource` | 一覧ではアクティブ。個別 GET が別のリソースまたは対象外の応答 |
| `unlisted_but_active` | 一覧にない。個別 GET ではアクティブ |

- 順序はタスク ID の昇順、同じタスクなら `kind` の宣言順で、同じ入力なら同じ順序です。1 つのタスクにつき `kind` は 1 つで、同時に複数に当てはまる場合（例: 削除かつ完了）は上の表の上にある方を出します。
- `--dry-run`: その Capture の個別 GET の結果から出します。追加の要求はありません。
- 適用: **apply の中で行ったすべての確認**（適用の開始時の確認と、書き込み・復旧・基準更新の直前の再確認）で見つけた矛盾を、まとめて出します。適用の途中の再確認で矛盾が見つかって `plan_hash_mismatch` で止まった場合も、原因を確認できます。どの確認で見つけたかは出しません。
  - 重複排除の単位は `(task_id, kind)` の組です。同じタスクの同じ矛盾が複数の確認で見つかっても 1 件です。同じタスクで種類が違う矛盾が確認ごとに見つかれば、種類ごとに 1 件ずつ、`task_id`、`kind` の順で並びます。
  - 適用の前に CLI が行う確認（Notion の Writer が要るかを調べるための確認）は、適用の確認には数えません。その確認で見つけた矛盾は適用結果に出ません。`--dry-run` で確認してください。
  - 確認が途中で失敗した場合（429、認証失敗、通信の失敗など）は、**失敗した確認より前に完了した確認の分だけ**を出します。失敗した確認は計画を作らないので、その分は出ません。最初の確認で失敗すれば空です。診断のための追加の要求や再試行はしません。
- 出すのはタスク ID と `kind` だけです。タイトル、説明、メモ、期限、ラベル、認証情報、HTTP 応答本文は出しません。取得できなかった情報を推測で補いません。
- 全件確認（`--full-observation`）は従来どおり束縛ごとの区分（`conflict` など）を出します。`detail_conflicts` は含みません。
- タスク単独の観測だけを `conflict` にする条件は、Capture 全体には及ばないので `detail_conflicts` には含めません。一覧と個別 GET のタイトル・説明・期限・優先度・ラベルの食い違い、確認済みの移動がそうです。`kind` は、現行の Capture 全体の矛盾（`detail_conflict`）を立てる条件だけを区別します。

## 完了済み紐付けの休止

完了済みで両側が一致した紐付けは、通常の確認では Todoist の個別 GET を省き、`dormant`（休止・今回未観測）として扱います。完了を確かめた結果でも、正常の確認でもありません。件数は `plan_counts.dormant` と適用結果の `counts.dormant` に出ます。`unchanged` や `confirmed` には数えず、休止だけなら終了コードは0です。休止はどこにも保存せず、毎回の入力から決め直します。

次の場合は、その確認の全体で休止を無効にし、以前と同じ範囲を読みます。dry-run の `dormancy` に結果を出します。

| `disabled_reasons` | 意味 |
|---|---|
| `unresolved_intent` | 未解決の意図がある |
| `completion_candidate` | 書き込み方向が有効な完了の候補があり得る。原因のページは `completion_candidate_pages` |
| `pinned_by_run` | 同じ適用の中の先の確認で無効になった |

`completion_candidate` は、実際に完了できると断定するものではなく、個別 GET の前の情報から安全側に判定します。繰り返しタスク、親のあるタスク、`to_notion` が有効なときに Todoist で削除された未完了のタスクのように、保留が続く候補があると、解消するまで休止は無効のままです。原因を表示するだけで、候補の除外はしません。

休止中の紐付けでは、Todoist 側の削除、別プロジェクトへの移動、移動先での再開は、休止が無効になる周期か全件確認まで検出しません。

## 全件確認（`--full-observation`）

```powershell
assignment-manager --config .	odoist.synthetic.json sync todoist --full-observation --human
```

```powershell
assignment-manager --config .	odoist.synthetic.json sync todoist --full-observation --show-plan --human
```

休止せずに全紐付けを観測する、独立した読み取り専用の操作です。Writer ロックを取らず、DB と承認ファイルを変更せず、リモートの状態を変える要求を送りません。読み取り用の POST（Todoist の主体、Notion の query）は送ります。承認に使える計画ハッシュは出さず（`plan_hash: null`）、結果はどこにも保存しません。修復もしません。

各紐付けを次の順で最初に当てはまる `class` に分類し、ほかに当てはまる区分を `flags` に出します。

| `class` | 意味 | 扱い |
|---|---|---|
| `not_read` | 予算・期限・打ち切りのため要求を送らなかった | 未確定 |
| `read_failed` | 送ったが有効な応答がない（祖先とセクションの読み取りを含む）。消失・削除とは扱わない | 未確定 |
| `conflict` | 一覧と個別の読み取りの矛盾、範囲外の応答、Notion の状態の矛盾 | 異常 |
| `notion_missing` | Notion の一覧にページがない | 異常 |
| `not_found` | 個別 GET が 404。削除とは断定できない | 異常 |
| `deleted` / `moved` | 削除済み / 別のプロジェクトかアカウント | 異常 |
| `reopened` | 基準が完了で、どちらかが未完了 | 異常 |
| `held` | その他の理由で計画が保留 | 異常 |
| `pending_sync` | 通常の同期で扱う操作がある | — |
| `consistent` | この時点で一致している | — |

`findings` には `consistent` と `pending_sync` 以外の紐付けを、`--show-plan` の `entries` には全紐付けを出します。中身はページ ID、タスク ID、区分だけです。`counts` は `bindings = observed + read_failed + not_read` が成り立ちます。

| 結果 | `status` | 終了コード |
|---|---|---:|
| 全件を観測し、異常がない | `consistent` | 0 |
| 全件を観測し、異常がある | `needs_review` | 6 |
| 未読・取得失敗がある、または打ち切り | `incomplete` | 2 |

打ち切りの理由は `error` に出ます: `observation_budget_insufficient`（予定数が予算を超える、または共通の読み取りの途中で予算が尽きた）、`observation_budget_exhausted`、`observation_deadline_exceeded`、`todoist_rate_limited`（再試行の後も 429。応答に待ち時間があれば `retry_after_seconds` に出す。ほかの結果では `null`）。完了の確認に必要な祖先やセクションの読み取りを送れなかった紐付けは `not_read`、有効な応答がなければ `read_failed` です。404 と範囲外・アーカイブ済み・削除済みの応答は答えが得られたものとして扱います。通常の同期では、セクションの 5xx はこれまでどおり保留です。アカウント、プロジェクト、一覧、Notion の読み取りといった共通の読み取りが失敗した場合は、dry-run と同じ `failed` / `blocked` になります（区分と件数は出しません。429 と遮断では dry-run と同じ `error` と[流量制限の項目](#流量制限と遮断)を出します）。予算か期限がこの段階で尽きた場合は、全紐付けを `not_read` にして `incomplete` を返します。

設定 `full_observation` は省略でき、値の範囲は次のとおりです。範囲外は `configuration_invalid` です。この設定は承認の内容に含まれないため、変更しても承認は失効しません。

| 項目 | 既定値 | 範囲 |
|---|---:|---|
| `todoist_interval_ms` | 200 | 50〜10,000 |
| `max_todoist_requests` | 10,000 | 1〜50,000 |
| `max_notion_requests` | 1,000 | 1〜5,000 |
| `deadline_seconds` | 3,600 | 60〜14,400 |

予算は HTTP の送信試行を数えます。再試行、一覧のページ、祖先とセクションの読み取りも含みます。200ms は公式に安全と示された間隔ではありません。祖先を読む可能性がある紐付けは1件につき50回分を予定数に含めるため、そのような紐付けが多いと予定数だけで予算不足になります。

## 版の更新と旧版への戻し方

5E-5C で計画ハッシュは v6 から v7、通常承認は `integrated-sync-v4` から `integrated-sync-v5` になりました（5E-5A では v5→v6、v3→v4）。復旧承認（`integrated-sync-v2`）と StateStore の schema v2 は変わりません。未解決の意図は、以前の版で作られたものもそのまま復旧できます。復旧の許可の内容は以前の版と同じなので、更新しても `current` のままです。

**更新するとき**: 定期実行を止めて新しいバイナリを置き、通常の3範囲を解除してから、必要な範囲だけを許可し直します。`--disable-writes` の範囲省略は復旧の許可も消すので使いません。

```powershell
assignment-manager --config .\todoist.synthetic.json sync todoist --disable-writes --scope metadata
```

```powershell
assignment-manager --config .\todoist.synthetic.json sync todoist --disable-writes --scope complete-todoist
```

```powershell
assignment-manager --config .\todoist.synthetic.json sync todoist --disable-writes --scope complete-notion
```

```powershell
assignment-manager --config .\todoist.synthetic.json sync todoist --status --human
```

`approvals` の `metadata_write`、`complete_todoist`、`complete_notion` が **`missing`** であることを確かめます。**`stale` は解除済みではありません。** 古い許可が残っている可能性があります。例外は `legacy_approval_ignored: true` の場合で、旧 v1 の承認ファイルがあると `metadata_write` は解除後も `stale` と表示します。このファイルはどの版も権限に使いませんが、`todoist-write-approval.v2.json` の `grants` に `metadata_write` がないことを確かめてください。解除が `approval_revoke_all_required` で失敗する場合は、承認ファイルを読めていないので、範囲省略の `--disable-writes` を実行し、必要な復旧の範囲も許可し直します。

確認の後、必要なら `budget` を設定し、必要な範囲を `--enable-writes --scope` で許可し、`--dry-run` で v7 のハッシュを取り直します。予算を後から変える場合も、同じく通常の範囲の許可し直しが必要です。更新後の最初の `--full-observation` は推奨です（必須ではありません）。

**旧版に戻すとき**: 順序を守ります。通常の許可を残したまま戻すと、以前の版（v3・v4）の許可が再び有効になることがあります（設定が同じなら承認の内容も同じになるため）。製品は承認ファイルを自動で削除しません。

1. 定期実行を止め、**新しいバイナリで**上の3つの解除と `--status` の確認を行う（3範囲が `missing`）。これで v5 の許可も、更新時に残っていた v3・v4 の許可も消えます。
2. 設定ファイルから、戻し先の版が知らない項目を削除する。5E-5B 以前（v6・`integrated-sync-v4`）へは `budget`、5E-5A より前へは `budget` と `full_observation`（旧版は未知の項目を拒否する）。
3. 旧版のバイナリを置き、`--status` で通常の3範囲が `missing` であることを確かめる。`current` があれば、その版で解除してから進む。
4. 必要な範囲を明示的に許可し直し、`--dry-run` で戻し先の版のハッシュ（5E-5A・5B は v6）を取り直す。旧版は v7 のハッシュを受け付けない。
5. 旧版には処理予算がないので、全候補を1回で実行する（安全上限は従来どおり）。延期していた候補は、旧版の最初の計画にそのまま現れる。

## JSON と終了コード

標準出力の既定値と `--json` はバージョン2の1行 JSON です。`--human` は同じ内容を整形します。表示形式で値と終了コードは変わりません。引数エラーと登録確認は標準エラー出力に出ます。適用結果の operations には課題 ID、UUID、確定・未実行・保留・結果不明などの状態、リモート受領の有無、基準確定の有無が含まれます。

| 終了コード | 意味 |
|---:|---|
| 0 | 選択した段階の成功、または変更なし |
| 1 | 読み取り・通信・保存などの失敗 |
| 2 | 引数、設定、承認、ハッシュ、上限、移行要求などによる停止 |
| 3 | 部分成功。隔離中の正常操作の成功、リモート受領後のローカル未確定、途中までの適用を含む |
| 4 | Writer ロック競合 |
| 5 | 結果不明の操作あり |
| 6 | 手動確認が必要。実行可能な復旧がない場合や保留のみの場合を含む |

`--status` はローカルの `pending` と `intents_by_state` を返します。適用結果の `counts.pending` と `pending_by_state` で残件を確認し、隔離中の適用後は `repreview_required` に従って再プレビューします。隔離の適用に `--recover` を指定すると終了コード2で停止します。

## 障害復旧とバックアップ

`state_journal_recovery_required` は、読み取り専用の `--status` や `--dry-run` では SQLite のロールバックができないことを示します。既存の `--disable-writes` で API 接続なしにローカル回復と承認解除ができます。`--apply` と `--recover` も SQLite が回復を要求した場合だけ Writer ロックの下で回復し、その後に通常のハッシュ・承認・復旧条件を確認します。DB と journal の保全、再試行条件、停止条件は復旧ガイドに従ってください。 [hot rollback journal からの復旧](TODOIST-STATE-RECOVERY.md#異常終了後に-hot-rollback-journal-が残った場合)

バックアップを復元する場合は、旧稼働先と定期実行を停止し、稼働 DB と復元元の接続を閉じます。次のコマンドは承認解除を含むローカル操作です。パスはコマンドの作業ディレクトリを基準に指定できます。

```powershell
assignment-manager --config .\todoist.synthetic.json sync todoist --begin-restore
assignment-manager --config .\todoist.synthetic.json sync todoist --begin-restore --from .\backup\todoist-state.sqlite3
assignment-manager --config .\todoist.synthetic.json sync todoist --status --human
```

`--from` 付きの実行だけでも、停止記録の永続化、承認解除、DB 差し替えの順で行います。停止中は `status`・意図調査・プレビューに `restore_stop` と `can_apply: false` が表示されます。`apply`、`recover`、承認発行、初期化、移行を拒否し、`disable-writes` でも停止は保持します。承認ファイルや停止記録をバックアップから復元しないでください。元の稼働 DB に戻す場合は、定期同期を停止したまま次を実行します。

```powershell
assignment-manager --config .\todoist.synthetic.json sync todoist --cancel-restore
```

元 DB の検証・差し替え・承認解除が済み、停止が解除されると `restore_cancelled` と `repreview_required: true` を返します。復帰後は新しいプレビューと必要な承認を用意してください。古いバックアップを使い続ける場合は、バックアップより後の独立した証跡が必要なので停止を維持します。 [管理された復元と保護範囲](TODOIST-STATE-RECOVERY.md#管理されたバックアップ復元)


## Phase 3E の準備

Phase 3E-4A の通常 CLI は、初回操作に `verified_initial_completion_v1` を適用します。両方向とも既定値は無効です。Todoist への送信は手動タスクを含むアクティブ階層を確認し、Notion への送信は完了元とその祖先を照合します。統合ポリシー更新前の CLI 承認は全範囲で失効するため、必要な範囲を再承認します。

実装レビュー後は専用の検証環境で、方向を1つずつ有効化して確認します。手順は [Phase 3E-4B 以降の確認](TODOIST-COMPLETION-SYNC.md#16-phase-3e-4a-のポリシーと-3e-4b-以降の確認) を参照してください。
