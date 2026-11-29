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

## プレビュー、適用、復旧

```powershell
assignment-manager --config .\todoist.synthetic.json sync todoist --dry-run
assignment-manager --config .\todoist.synthetic.json sync todoist --dry-run --show-plan --human
assignment-manager --config .\todoist.synthetic.json sync todoist --apply --expect-plan-hash $reviewedPlanHash
assignment-manager --config .\todoist.synthetic.json sync todoist --recover --expect-plan-hash $reviewedRecoveryHash
```

プレビューは読み取り専用です。実行段階、候補数、基準、保留、未解決操作、上限、必要な承認と不足、適用可否を表示します。`--show-plan` は単独でも指定でき、変更前後や復旧意図の詳細を表示します。手動説明や認証を含み得る URL は表示から省きます。ステータス・メタデータだけのプレビューに Completion Writer の資格情報は不要です。Writer が必要な場合は不足やボット不一致を表示し、その段階の書き込みを拒否します。

確認した `todoist-integrated-v1` ハッシュの完全な値を渡します。旧 `todoist-v1` ハッシュは引数エラーになります。前回と異なるポリシーや最新状態で再計算したハッシュが一致しない場合は、ローカル状態とリモートを変更する前に停止します。ハッシュの一致と方向別承認の両方が必要です。基準状態だけの更新には確認済みハッシュを使用します。

復旧、ローカル基準・所有権更新、新規書き込みの順に段階を選びます。復旧段階では表示された1件を扱います。`--recover` は復旧段階専用で、`--apply` でも復旧を実行できます。復旧や基準の確立後に `repreview_required` が true なら、次の操作には新しいプレビューを取ります。結果不明は保存した UUID と意図を確認し、新規操作を止めます。一方だけの再オープンは保留になります。

## JSON と終了コード

標準出力の既定値と `--json` はバージョン2の1行 JSON です。`--human` は同じ内容を整形します。表示形式で値と終了コードは変わりません。引数エラーと登録確認は標準エラー出力に出ます。適用結果の operations には課題 ID、UUID、確定・未実行・保留・結果不明などの状態、リモート受領の有無、基準確定の有無が含まれます。

| 終了コード | 意味 |
|---:|---|
| 0 | 選択した段階の成功、または変更なし |
| 1 | 読み取り・通信・保存などの失敗 |
| 2 | 引数、設定、承認、ハッシュ、上限、移行要求などによる停止 |
| 3 | 部分成功。リモート受領後のローカル未確定や、途中までの適用を含む |
| 4 | Writer ロック競合 |
| 5 | 結果不明の操作あり |
| 6 | 手動確認が必要。実行可能な復旧がない場合や保留のみの場合を含む |

## 障害復旧とバックアップ

1. 適用を止め、`--disable-writes` で承認を解除します。DB を開けない場合は全接続を停止した上で、承認ファイルを隔離します。
2. [バックアップ・復旧手順](TODOIST-STATE-RECOVERY.md) に沿い、別ディレクトリで復元を確認します。承認ファイルは復元対象から除外します。
3. バックアップ以降の書き込みと UUID を照合します。未解決操作は元の意図を保持し、対象を確認しながら復旧します。
4. 復元後に対象、承認範囲、上限を確認し、再承認とプレビューを行います。

同じパスへの上書きで OS が作成時刻を保持する場合があります。作成時刻から DB の巻き戻りを完全には検出できないため、復元前後の承認の取り扱いを手順に含めます。Writer 排他の範囲は1稼働 StateStore です。

## Phase 3E の準備

完了方向は実API未検証です。通常CLIには独立した子孫・セクション証拠を渡す設定やオプションがありません。アクティブ一覧だけを使う親子判定は合成テストに限定しています。完了方向の設定や承認を付けても、この証拠がない送信は保留します。自動再オープンは提供しません。

Phase 3E は、ユーザーが許可した専用の Notion 課題・授業データソース、少数の合成課題、個人用の非共有・非公開 Todoist 検証プロジェクト、別の StateStore を用意してから始めます。Reader と Completion Writer は検証対象だけに接続し、ボット ID、親 DB、列と選択肢 ID、Todoist アカウント ID を確認します。最初は完了方向無効・少量上限で読み取りと作成・更新を確認します。完了の書き込みは専用対象と証拠、実施内容の承認をそろえた後の段階です。確認順は [完了同期の検証計画](TODOIST-COMPLETION-SYNC.md#10-実装順と本番検証) を参照してください。
