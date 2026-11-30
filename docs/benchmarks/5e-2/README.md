# Phase 3E-5E-2 の測定条件と結果

説明と判断は [性能調査と計画](../../TODOIST-PERFORMANCE-PLAN.md) §6.10〜§6.12。値はすべて合成データによる。

| ファイル | 内容 |
| --- | --- |
| `normal.json`、`stress.json` | 本測定の 48 条件（暖機 1・本測定 20）と 11 条件（暖機 1・本測定 5） |
| `recheck.json` | keep-alive の修正前後を比べた 8 条件 |
| `compare.json` | query の改善前後を比べた 9 条件 |
| `results-r2.csv` | **正式な基準値**（query の改善後） |
| `results.csv` | 旧値 r1。時間は合成サーバーの query の負荷を含む。改変しない |
| `summarize.py` | JSON Lines から CSV を作る |

実行の方法は計画書 §6.11 の PowerShell の例と同じ。出力名は既存の記録と重ならないものにする。

## 生ログ

`target/am-bench/` にあり Git の対象外。**`cargo clean` で消える。** r1 の写しは `target/am-bench/archive-5e2-r1/`（`SHA256SUMS` あり）。

2026-12-01 に、リポジトリ外の `D:/am-bench-archive/5e-2/` へ写しを退避した（Git 対象外、既存ファイルなしの新しいディレクトリ）。対象は下表の 8 件、試走 2 件（`5e2-pilot-*`）、`review.jsonl`、`archive-5e2-r1/` で、`SHA256SUMS` を置いた。下表のハッシュと `target/am-bench/` の原本は一致し、`archive-5e2-r1/SHA256SUMS` の 11 件も一致した。この場所は個人の機器に依存するので、他の機器では存在しない。

`summarize.py` で生ログから作り直した CSV は、`results-r2.csv` とバイト単位で一致した。`results.csv`（r1）は旧版の集計スクリプトで作ったので列が少ないが、共通の 23 列は 166 行すべて一致した。

## 測定環境の違い（r1 と r2）

| 項目 | r1（`results.csv`） | r2（`results-r2.csv`、正式な基準値） |
| --- | --- | --- |
| 電源プラン | 究極のパフォーマンス | バランス |
| 開始時の CPU 使用率 | 24%（他のアプリを起動したまま） | 1〜9% |
| 空きメモリ | 約 6.8 GiB | 約 10.5 GiB |
| 合成サーバーの一覧 | 全件を複製してからページを切り出す | 該当ページだけを複製 |
| 測定回数 | 通常 48 条件は暖機 1・本測定 20、ストレス 11 条件は暖機 1・本測定 5 | 同じ |
| seed、ビルド | seed 1、release、`--locked --offline`、rustc 1.97.1、直列 | 同じ |

| ファイル（`.jsonl`） | SHA-256 |
| --- | --- |
| `5e2r-normal` | `15d8a31e361c8cab7613882f890aeed6b7cdb9300cb328672dc225014ca55f5d` |
| `5e2r-stress` | `5c7a3d2b1dab8cda61c760fa24d06282642fca7c5040cf0dbc2dd5b460dd4b9d` |
| `5e2r-before` | `8c4a5a3352ee6e115ab4c21aeab8132fb2767b337c0d9a9712383fe7ea08172d` |
| `5e2r-after` | `1dc01215ce015d6256dfb883aebd7b063b88f46026fe430fe4887bbbdd288d6e` |
| `5e2r2-compare-before` | `d09449e9eed0f09f321ee37091c1c88d2cea9bf05572e30f417c2e341e9bc4f3` |
| `5e2r2-compare-after` | `c5d83e3dde0d40e7a3a6d4a76326c8e272cdf0cf542790d392dbddd3b4560576` |
| `5e2r2-normal` | `b2a7765b91c7a69508eb99a031c6ea5159d81324f6a06445819c2836e1d5b439` |
| `5e2r2-stress` | `3e82a0caaf22d298c34f84960a0d0a19dd28da558dc4c4add67954d5b353a9eb` |
