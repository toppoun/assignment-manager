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
  }
}
```

相対の保存先は設定ファイルの親から解決します。旧設定はローカルのステータス確認と移行に使えます。オンライン操作と Reader の登録には、明示した `notion_reader_bot_id` が必要です。省略時の方向はメタデータ有効、完了は両方向無効、完了上限は両方向0件です。完了方向を有効にする構成にはその方向の正の上限と、完了・未完了それぞれの選択肢 ID が必要です。Notion 方向には別ボットの Writer 設定も必要です。`complete_option_id` は `completed_status_ids` のいずれかを指定します。実際の Notion スキーマと対象の親 DB は読み取り時に照合します。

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

確認した `todoist-integrated-v5` ハッシュの完全な値を渡します。旧ハッシュは引数エラーになります。適用時は Writer ロック下で最新状態から未解決意図、隔離範囲、通常計画を再計算します。ハッシュが異なる場合は再プレビューが必要です。基準状態だけの更新にも確認済みハッシュを使用します。通常承認は `integrated-sync-v3`、方向別の復旧承認は `integrated-sync-v2` で照合します。今回の読み戻し対象の変更で、現行承認の取り直しは不要です。

復旧、ローカル基準・所有権更新、新規書き込みの順に段階を選びます。復旧候補は現在の観測で確定できる読み戻し、初回送信が可能な `prepared`、条件を満たした再送の順に選び、同順位ではページ ID 順とします。対象単位で確認できない候補は `recovery` に理由を表示します。選んだ `selected_recovery` に必要な承認は `required_approvals` と `missing_approvals` で確認できます。選択済みの復旧が承認不足、上限超過、前提の変化で停止した場合は再プレビューが必要です。一方だけの再オープンは保留になります。

実行可能な復旧がない場合、`isolation` に未解決意図、保護するページとタスクの階層、新規作成の制限、全体停止理由を表示します。`--apply` でレビュー済みの独立した通常操作を適用できます。`isolation.blocked_operations` には隔離で保留した通常操作の種別と理由を表示します。通常計画の上限は実行可と判定された操作の全件に適用します。複数操作の途中に保護範囲や保留意図が変化した場合は停止します。

復旧段階の `recovery_sends` は選ばれた1件の書き込み消費数で、読み戻しは0件、初回送信や再送は1件です。該当種別の上限が0なら送信を拒否します。未選択の候補と背景計画は復旧の上限に加算しません。背景計画の件数と上限超過は引き続き表示し、新規書き込み段階では通常計画全体に従来の上限を適用します。

`--recover` は復旧段階専用で、`--apply` でも復旧を実行できます。1回につき最大1件を扱い、その結果を反映した計画を改めて確認できるようにします。`repreview_required` が true なら次の操作前に新しいプレビューを取ります。復旧上限は1回の実行に適用されるため、定期実行に組み込む場合は実行周期内の累積書き込みにも別途上限が必要です。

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
