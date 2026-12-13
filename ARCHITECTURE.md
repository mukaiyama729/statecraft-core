# statecraft-core の状態管理と使い方

**Provider が値の作り方を定義し、ProviderScope が現在の値と runtime を所有します。**
アプリは Consumer に渡される短命な Ref で状態を読み書きします。Provider の `watch` は依存を記録し、
Consumer の `watch` は Consumer の再計算を要求します。

たとえば、バッテリー残量 `BATTERY` が 20% 未満なら警告 `LOW` を表示するとします。
アプリが書き換えるのは残量だけです。警告の要否はコンテナが必要に応じて再計算します。

```mermaid
flowchart LR
    App["アプリ / ConsumerRef"] -->|with_notifier| B
    subgraph C["ProviderScope"]
        B["BATTERY 残量 25%"]
        L["LOW 警告 false"]
        L -->|watch で残量を読む| B
        B -.->|変更時に再計算の対象にする| L
    end
    App -->|read| L
    L -->|listen で登録した関数に通知| UI["警告表示"]
```

## 残量を変更して警告を受け取る

自分で変更する残量には `NotifierProvider` を使います。`Notifier` の `build` が初期値を返し、
アプリは `ConsumerRef::with_notifier` を通じて新しい値を書き込みます。
残量から決まる警告には、計算式を指定できる `Provider` を使います。

同じ操作を実行できる例は [`examples/battery.rs`](examples/battery.rs) にあります。
`scope.build_consumer` と `scope.with_consumer` のクロージャ内だけ `ConsumerRef` を使えます。
Scope はクロージャ実行中に可変借用されるため、Notifier 更新の後の `scope.flush()` はクロージャの外で呼びます。

```rust
use statecraft_core::{
    container::ContainerError,
    notifier::Notifier,
    provider::{NotifierProvider, Provider},
    reference::Ref,
    ConsumerError, ProviderScope,
};

struct Battery;

impl Notifier for Battery {
    type State = u8;

    fn build(&mut self, _: &mut Ref<'_>) -> Result<u8, ContainerError> {
        Ok(25)
    }
}

static BATTERY: NotifierProvider<Battery> = NotifierProvider::new("battery", || Battery);
static LOW: Provider<bool> = Provider::try_new("low", |r| Ok(r.watch(&BATTERY)? < 20));

fn main() -> Result<(), ConsumerError> {
    let mut scope = ProviderScope::new();
    let mut consumer = scope.consumer();
    assert!(!scope.build_consumer(&mut consumer, |ref_| ref_.watch(&LOW))?);

    let (battery_sub, low_sub) = scope.with_consumer(&mut consumer, |ref_| {
        let battery_sub = ref_.listen(&BATTERY, |old, new| {
            println!("残量 {old:?} → {new}");
        })?;
        let low_sub = ref_.listen(&LOW, |old, new| {
            println!("警告 {old:?} → {new}");
        })?;
        assert_eq!(ref_.read(&BATTERY)?, 25);
        ref_.with_notifier(&BATTERY, |_, ctx| {
            ctx.update_state(|level| level.saturating_sub(10))
        })?;
        Ok((battery_sub, low_sub))
    })?; // 残量 Some(25) → 15

    let report = scope.flush(); // 警告 Some(false) → true
    assert!(report.is_success());
    assert!(scope.build_consumer(&mut consumer, |ref_| ref_.watch(&LOW))?);

    scope.with_consumer(&mut consumer, |ref_| {
        ref_.with_notifier(&BATTERY, |_, ctx| ctx.set_state(12))
    })?; // 残量 Some(15) → 12
    assert!(scope.with_consumer(&mut consumer, |ref_| ref_.read(&LOW))?);

    scope.with_consumer(&mut consumer, |ref_| {
        assert!(ref_.unlisten(&battery_sub));
        assert!(ref_.unlisten(&low_sub));
        Ok(())
    })?;
    Ok(())
}
```

### 最初の読み取りで何が作られるか

1. `ProviderScope::new()` は空の Scope を作ります。Consumer の `watch(&LOW)` で初めて
   `LOW` の値と再計算用の状態が Scope に登録されます。
2. `LOW` の計算中に `r.watch(&BATTERY)` が呼ばれ、コンテナが `Battery` を作ります。
   `build` の戻り値 `25` を保存して `LOW` に渡します。
3. コンテナは `25 < 20` の結果 `false` と、`LOW` が `BATTERY` に依存することを保存します。
   以後、変更がなければ保存済みの値を返します。

### 状態はどこに保存されるか

`static` な定義は複数の Scope で共有できます。識別子 `ProviderId` は
[ProviderMeta のアドレス](src/provider/base.rs)から決まるため、同名の別定義も区別できます。
次の図は、最初の読み取りを終えた Scope の内部状態です。

```mermaid
flowchart TD
    M["ProviderPointerManager"] -->|BATTERY の ID| B["ProviderPointer"]
    M -->|LOW の ID| L["ProviderPointer"]
    B --> BE["NotifierElement"]
    BE --> N["Battery 本体"]
    BE --> V["ProviderElement（u8）<br/>現在値 25"]
    L --> F["ProviderElement（bool）<br/>現在値 false"]
```

[ProviderPointer](src/container/pointer.rs) は、定義への参照、値の保存先、再計算用の関数をまとめます。
こうして型の異なる値を[同じ管理表](src/container/pointer_manager.rs)で扱い、
読み取り時には指定した Provider の型に合わせて[保存値](src/element/element.rs)を取り出します。
[NotifierElement](src/element/notifier_element.rs) は値と一緒に Notifier 本体も保持するため、
`with_notifier` を繰り返し呼んでも同じ `Battery` を使えます。
別のコンテナで `BATTERY` を初めて読むと、こちらの残量を変更した後でも 25 から始まります。

### 更新と通知はいつ起きるか

```mermaid
sequenceDiagram
    participant A as アプリ / ConsumerRef
    participant C as ProviderScope
    participant B as 残量の購読者
    participant L as 警告の購読者
    A->>C: with_notifier で残量を 10 減らす
    C->>C: 15 を保存し、LOW を再計算待ちにする
    C->>B: 25 → 15
    C-->>A: 更新完了
    A->>C: flush()
    C->>C: LOW を再計算し true を保存
    C->>L: false → true
    C-->>A: FlushReport
    A->>C: with_notifier 内で ctx.set_state(12)
    C->>B: 15 → 12
    C-->>A: 更新完了
    A->>C: read で LOW を取得
    C->>C: LOW は引き続き true
    C-->>A: true（警告の通知なし）
```

- **書き込んだ値**は `ctx.set_state(next)` や `ctx.update_state(f)` の呼び出し中に保存され、
  変化があればその場で購読者に通知されます。`ctx.state()?` で現在値を参照できます。
  `with_notifier` に渡したクロージャは第 1 引数に Notifier を受け取ります。ここに
  [更新ロジックをメソッドとしてまとめる](tests/provider.rs)こともできます。
- **依存する値**は次の `read` や、購読中なら `flush` でも再計算されます。
  既定では、前後の値が異なるときだけ購読者に通知し、その値を使う Provider に変更を伝えます。
  Notifier では `update_should_notify` で判定を変更できます。通知を抑えても新しい値は保存されます。

## 目的別の API

| やりたいこと | 呼び出し方と挙動 |
| --- | --- |
| 値を作る | `Provider::new("limit", \|_\| 20u8)` で値を返す関数を指定。例のように `?` を使う場合は `Provider::try_new` で `Result` を返す。 |
| 値を読む | Consumer の `with_ref` に渡される `ref.read(&BATTERY)?` は値を複製し、`ref.read_ref(&BATTERY)?` は Ref の操作中だけ保存値を借用する。 |
| 値を変更する | `ref.with_notifier(&BATTERY, ...)` の中で、値を指定するなら `ctx.set_state(12)`、現在値から計算するなら `ctx.update_state(f)` を使う。 |
| 計算中に別の値を使う | `r.read(&BATTERY)?` はその時点の値を取得。`r.watch(&BATTERY)?` は変更も追跡する。`LOW` で `read` に替えると残量を変更しても警告は自動で更新されない。 |
| 変更を受け取る | `ref.listen(&LOW, callback)?` は Consumer が生きている間、登録後の変更を通知。`listen_with_options(..., true)` は登録時にも現在値を渡す。 |
| 次の読み取りで作り直す | `ref.invalidate(&LOW)` は対象を無効にする。購読中なら Scope の `flush` で再計算できる。未初期化なら `false`。 |
| 今すぐ作り直す | `ref.refresh(&LOW)?` は `invalidate` に続けて読み取る。 |
| 予約を処理する | `scope.flush()` は再計算の待ち行列を処理。Core単体では非同期 provider を `scope.poll_async(cx)` で進め、Embassy連携では [`ScopeDriver::run`](integrations/embassy/README.md) が自動で駆動する。 |
| 購読をやめる | `ref.unlisten(&subscription)` で明示解除できる。Consumer を破棄すると、購読も Scope の次回操作時に解除される。 |
| 状態を破棄する | `ref.remove(&BATTERY)` は対象の状態・購読・依存関係を削除。`scope.clear()` は Scope の状態を空にする。 |

### 再計算を最小限にする仕組み

[ProviderScope 内部の Container](src/container/provider_container.rs) の `ensure_by_id` が読み取り前に状態を調べ、
`commit_value` が計算結果や書き込みを反映します。

- 初期値がないときは `Uninitialized`、保存済みで最新なら `Clean`、再計算が必要なら `Dirty` です。
  同期の計算が成功すると、その回の `watch` で集めた依存先に[依存グラフ](src/dependency/graph.rs)を更新します。
  分岐で使わなくなった依存先は外れ、循環を検出すると `ContainerError::CircularDependency` を返します。
- 残量が変わると直接依存する `LOW` は `Dirty` になります。さらに `LOW` を使う表示文があれば、
  コンテナは表示文を `maybe_dirty` に記録します。表示文を読むときには先に `LOW` を確認し、
  警告が変わっていなければ表示文の計算を省けます。
- 再計算の[待ち行列](src/schedular/queue.rs)には購読中の Provider と開始済みの非同期 Provider が
  必要に応じて入ります。同じ ID の予約は 1 件にまとまります。購読のない同期 Provider も、
  自分自身や依存する側から読まれたときに最新になります。

## 非同期で残量を取得する

1 回の取得には `FutureProvider`、連続した入力には `StreamProvider` を使います。
初回の `read` は処理を登録して `AsyncValue::Loading` を返します。
Scope を所有するタスクが `poll_async` を呼ぶと、まず `flush` が走り、
登録中の各 Future / Stream が最大 1 回進みます。手動 polling のほか、
[`statecraft-core-embassy`](integrations/embassy/README.md) の `ScopeDriver`
を使うと Embassy の task waker に接続して自動で次の poll を進められます。

```rust
use core::task::{Context, Waker};
use statecraft_core::{
    async_runtime::AsyncValue,
    provider::FutureProvider,
    ConsumerError, ProviderScope,
};

static BATTERY: FutureProvider<u8, ()> =
    FutureProvider::new("battery", |_| Box::pin(async { Ok(25) }));

fn main() -> Result<(), ConsumerError> {
    let mut scope = ProviderScope::new();
    let mut consumer = scope.consumer();
    assert_eq!(
        scope.with_consumer(&mut consumer, |ref_| ref_.read(&BATTERY))?,
        AsyncValue::Loading
    );

    // この例は即座に完了するため、手動で 1 回進めればよい。
    let mut cx = Context::from_waker(Waker::noop());
    let report = scope.poll_async(&mut cx);
    assert!(report.refresh.is_success() && report.failures.is_empty());
    assert_eq!(
        scope.with_consumer(&mut consumer, |ref_| ref_.read(&BATTERY))?,
        AsyncValue::Data(25)
    );
    Ok(())
}
```

取得処理が `Err(e)` を返すと状態は `AsyncValue::Error(e)` になります。
結果も同期と同じ経路で保存・通知され、`watch` している側には次の読み取りや購読中の再計算で反映されます。

### 非同期 Provider の状態遷移を追う

`AsyncRef::watch(&BATTERY).await` は、その時点の状態を返して通常の依存関係を登録します。依存先が変わると、下流 Job は再構築されます。下流 Job を再起動せず、Job 開始時点の状態と、それ以降の `Loading` / `Data` / `Error` の遷移を順番に読みたい場合は `watch_updates` を使います。

```rust
let mut updates = ref_.watch_updates(&BATTERY);
while let Some(update) = updates.next().await {
    let update = update?;
    match &*update {
        AsyncValue::Loading => { /* 取得中 */ }
        AsyncValue::Data(value) => { /* 完了値 */ }
        AsyncValue::Error(error) => { /* 取得エラー */ }
    }
}
```

各項目は `AsyncUpdate<P::State>` で、状態への参照に加えて revision と provider generation を持ちます。履歴購読は依存関係を追加せず、購読元の Job 終了時に閉じます。Job が `watch_updates` に到達する前の遷移も返せるよう、Scope は async Job が動作している間、async Provider の履歴を保持します。遅れて購読先が決まる設計のため保持量に上限はなく、長時間動く Job があると履歴も増え続ける場合があります。API は async Provider 用です。

実際の I/O 待ちには実行環境が渡す `Context` を使います。
`AsyncNotifierProvider` では、`with_async_notifier` で状態を書き込むと実行中の処理が停止します。
別の非同期処理に置き換えるには `run_async_notifier` を使います。
[非同期参照 API](src/async_runtime/async_ref.rs)と
[遅延購読の更新履歴 API](src/async_runtime/updates.rs)、
[非同期 Notifier のテスト](tests/async_providers.rs)も参照してください。

このライブラリは [`no_std + alloc`](src/lib.rs) で動作します。上の例は PC 上での実行を想定しています。
ベアメタル環境ではヒープアロケータが必要です。コンテナは 1 つのタスクが所有し、
別コアから操作するときは所有タスクにメッセージを送ります。Embassy integration も
同じ所有モデルを使い、`ScopeDriver::run` が `ProviderScope::poll_async` を駆動します。

## 実行できる例

リポジトリのルートから次を実行すると、同期 Notifier の更新、非同期の遅延履歴購読、
Embassy task による自動 polling を確認できます。

```sh
cargo run --example battery
cargo run --example async_updates
cargo check --manifest-path integrations/embassy/Cargo.toml --target thumbv8m.main-none-eabihf --lib
```

- [`examples/battery.rs`](examples/battery.rs) は Embassy Channel のコマンドで Notifier を更新し、派生 Provider の再計算と Consumer dirty 通知後の再 build を表示します。
- [`examples/async_updates.rs`](examples/async_updates.rs) は Embassy の `Signal` で下流の購読開始を遅らせ、上流が `Loading → Data` / `Loading → Error` に進んだ後も `watch_updates` が両方の状態を順に届ける様子を表示します。
- `cargo check` は no_std Embassy integration を Cortex-M 向け target でコンパイルします。ホスト上で動く Embassy executor の例は上記 2 つです。
