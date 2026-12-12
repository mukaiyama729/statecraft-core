# 非同期 Provider の読み方

`ProviderContainer` を所有するタスクが `poll_async` を呼ぶと、登録中の Future と
Stream がそれぞれ最大 1 回進む。非同期処理の結果は `AsyncValue` として保存される。
同期 Provider からも同じ `watch` で変更を追跡できる。

## 温度を取得する例

ここではセンサーの代わりに、設定値に応じた温度をすぐに返す関数を使う。
`cargo test --doc` でこの例を実行できる。

```rust
extern crate alloc;
use alloc::boxed::Box;
use core::task::{Context, Waker};
use statecraft_core::{
    async_runtime::AsyncValue,
    container::{ContainerError, ProviderContainer},
    provider::{FutureProvider, Provider},
};

static SENSOR_CONFIG: Provider<u32> = Provider::new("offset", |_| 2);

async fn read_temperature(offset: u32) -> Result<u32, ContainerError> {
    Ok(29 + offset)
}

static TEMPERATURE: FutureProvider<u32, ContainerError> =
    FutureProvider::new("temperature", |r| {
        Box::pin(async move {
            let offset = r.watch(&SENSOR_CONFIG).await?;
            read_temperature(offset).await
        })
    });

static IS_HOT: Provider<bool> = Provider::try_new("is_hot", |r| {
    Ok(matches!(r.watch(&TEMPERATURE)?, AsyncValue::Data(t) if t >= 30))
});

# fn main() -> Result<(), ContainerError> {
let mut container = ProviderContainer::new();
assert!(!container.read(&IS_HOT)?);
assert_eq!(container.read(&TEMPERATURE)?, AsyncValue::Loading);

// この例は手動で進めるので wake を無視できる。
let mut cx = Context::from_waker(Waker::noop());
for expected_jobs in [1, 0] {
    let report = container.poll_async(&mut cx);
    assert!(report.refresh.is_success() && report.failures.is_empty());
    assert_eq!(report.live_jobs, expected_jobs);
}

assert_eq!(container.read(&TEMPERATURE)?, AsyncValue::Data(31));
assert!(container.read(&IS_HOT)?);
# Ok(())
# }
```

## どの順にコードを読むか

| タイミング | 関数とファイル | 起きること |
| --- | --- | --- |
| 最初の read | `container/provider_container.rs` の `ensure_by_id` | IS_HOT が TEMPERATURE を watch し、登録済みの再計算関数を呼ぶ。 |
| 同じ read の途中 | `container/async_support.rs` の `rebuild_future` → `start_async` | 新しい世代の Job を登録し、Loading を返す。IS_HOT は false になる。 |
| 1 回目の poll | `async_runtime/async_ref.rs` の `request` | SENSOR_CONFIG の要求を受信箱に積んで停止する。Container は引き続き使える。 |
| 2 回目の poll の前半 | `container/async_support.rs` の `prepare_async_job` → `async_read` | 設定値を読み、TEMPERATURE から SENSOR_CONFIG への依存を登録する。 |
| 2 回目の poll の後半 | `async_runtime/job.rs` の `poll` → `commit_value` | 応答を受けて Future が完了する。Data(31) を保存し、IS_HOT を再計算の対象にする。 |
| 次の read | `ensure_by_id` | IS_HOT を再計算し true を返す。購読中なら次の flush でも再計算される。 |

`AsyncRef::read` はその時点の状態を読み、`AsyncRef::watch` は成功時に依存も追加する。
非同期 Provider を対象にした場合、どちらも Container からの応答が届いた時点で
`await` が終わる。対象が処理中なら `Loading` を受け取る。

## 再起動と停止

- `async_runtime/runtime.rs` の `generations` は完了後も残る。設定値が変わると
  Scheduler は購読者がいない TEMPERATURE も再起動する。再構築時に以前の依存を
  解除し、実際に通った分岐の watch を集め直す。
- 実行中の処理は `jobs` が所有する。置き換え、`remove`、`clear` によって
  Future / Stream が Drop される。外部デバイスの処理の停止はドライバ側で扱う。
- Stream の Err は 1 件のイベントとして扱い、終了時は最後の値を保持する。
  空のまま終了すると Loading が残る。
- `with_async_notifier` で状態を書き込むと実行中の処理が止まる。
  `run_async_notifier` は既存の依存を残して新しい操作を開始する。
  依存先が変わると同じ Notifier の build が再実行される。

## 実際のタスクから呼ぶとき

初回の読み取りや外部コマンドで状態を変更した後は、所有タスクが `poll_async` を呼ぶ。
入出力の待機には Executor が渡す Context を使い、コマンドの受信も同じタスクで
poll する。受信箱や Stream に続きがある場合は Container が次の poll を依頼する。
`live_jobs` には外部入力を待つ Job も含まれるため、件数だけでループを回すと空回りする。

`report.refresh.failures` は最初の再計算、`report.failures` は Job の検証や反映の失敗を表す。
センサーなどが返した Err は `AsyncValue::Error` に入る。自動リトライと購読解除時の
自動破棄は未実装。ベアメタルではアプリ側にヒープアロケータが必要になる。
