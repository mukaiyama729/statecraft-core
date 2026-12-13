# statecraft-core の状態管理と使い方

**Provider が値の作り方を定義し、ProviderContainer が現在の値を持ちます。**
アプリは `read` で値を取得し、`with_notifier` で状態を変更します。別の値から計算する
Provider は `watch` で依存先を記録し、アプリは `listen` で変更通知を受け取ります。

たとえば、バッテリー残量 `BATTERY` が 20% 未満なら警告 `LOW` を表示するとします。
アプリが書き換えるのは残量だけです。警告の要否はコンテナが必要に応じて再計算します。

```mermaid
flowchart LR
    App["アプリ"] -->|with_notifier| B
    subgraph C["ProviderContainer"]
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
アプリは `with_notifier` を通じて新しい値を書き込みます。
残量から決まる警告には、計算式を指定できる `Provider` を使います。

以下の Rust 例はそれぞれ単独で試せます。リポジトリのルートに `examples` ディレクトリを作り、
試したい例を `examples/battery.rs` に保存して `cargo run --example battery` を実行します。

```rust
use statecraft_core::{
    container::{ContainerError, ProviderContainer},
    notifier::Notifier,
    provider::{NotifierProvider, Provider},
    reference::Ref,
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

fn main() -> Result<(), ContainerError> {
    let mut c = ProviderContainer::new();
    assert!(!c.read(&LOW)?); // 初回は BATTERY も初期化する
    assert_eq!(*c.read_ref(&BATTERY)?, 25);

    let battery_sub = c.listen(&BATTERY, |old, new| {
        println!("残量 {old:?} → {new}");
    })?;
    let low_sub = c.listen(&LOW, |old, new| {
        println!("警告 {old:?} → {new}");
    })?;

    c.with_notifier(&BATTERY, |_, ctx| {
        ctx.update_state(|level| level.saturating_sub(10))
    })?; // 残量 Some(25) → 15

    let report = c.flush(); // 警告 Some(false) → true
    assert!(report.is_success());
    assert!(c.read(&LOW)?);

    c.with_notifier(&BATTERY, |_, ctx| ctx.set_state(12))?; // 残量 Some(15) → 12
    assert!(c.read(&LOW)?); // 再計算しても true のまま。警告の通知はない

    c.unsubscribe(&battery_sub);
    c.unsubscribe(&low_sub);
    Ok(())
}
```

### 最初の読み取りで何が作られるか

1. `ProviderContainer::new()` は空のコンテナを作ります。`read(&LOW)` で初めて
   `LOW` の定義、値の保存先、再計算用の関数がコンテナに登録されます。
2. `LOW` の計算中に `r.watch(&BATTERY)` が呼ばれ、コンテナが `Battery` を作ります。
   `build` の戻り値 `25` を保存して `LOW` に渡します。
3. コンテナは `25 < 20` の結果 `false` と、`LOW` が `BATTERY` に依存することを保存します。
   以後、変更がなければ保存済みの値を返します。

### 状態はどこに保存されるか

`static` な定義は複数のコンテナで共有できます。識別子 `ProviderId` は
[ProviderMeta のアドレス](src/provider/base.rs)から決まるため、同名の別定義も区別できます。
次の図は、最初の読み取りを終えたコンテナの中身です。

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
    participant A as アプリ
    participant C as ProviderContainer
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
| 値を読む | `c.read(&BATTERY)?` は値を複製。`c.read_ref(&BATTERY)?` は保存値を借用する。参照を使い終えるとコンテナを再び可変借用できる。 |
| 値を変更する | `c.with_notifier(&BATTERY, ...)` の中で、値を指定するなら `ctx.set_state(12)`、現在値から計算するなら `ctx.update_state(f)` を使う。 |
| 計算中に別の値を使う | `r.read(&BATTERY)?` はその時点の値を取得。`r.watch(&BATTERY)?` は変更も追跡する。`LOW` で `read` に替えると残量を変更しても警告は自動で更新されない。 |
| 変更を受け取る | `c.listen(&LOW, callback)?` は登録後の変更を通知。`c.listen_with_options(&LOW, callback, true)?` は登録時にも `callback(None, 現在値への参照)` を呼ぶ。 |
| 次の読み取りで作り直す | `c.invalidate(&LOW)` は登録済みの対象を無効にする。購読中なら `flush` でも再計算できる。未登録なら `false`。 |
| 今すぐ作り直す | `c.refresh(&LOW)?` は `invalidate` に続けて `read` を実行。`BATTERY` に使うと `build` が再実行され、この例では 25 に戻る。 |
| 予約を処理する | `c.flush()` は再計算の待ち行列を処理。`c.flush_with_budget(n)` は最大 n 件を処理する。戻り値の `failures` と `pending` で失敗と残件を確認できる。 |
| 購読をやめる | 登録したコンテナで `c.unsubscribe(&sub)` を呼ぶ。`Subscription` をドロップしても購読は残る。最後の購読を解除しても値は残る。 |
| 状態を破棄する | `c.remove(&BATTERY)` は対象の値・購読・依存関係などを削除。次の読み取りで再作成する。`c.clear()` はコンテナ全体を空にする。 |

### 再計算を最小限にする仕組み

[ProviderContainer](src/container/provider_container.rs) の `ensure_by_id` が読み取り前に状態を調べ、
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
コンテナを所有するタスクが `poll_async` を呼ぶと、まず `flush` が走り、
登録中の各 Future / Stream が最大 1 回進みます。

```rust
use core::task::{Context, Waker};
use statecraft_core::{
    async_runtime::AsyncValue,
    container::{ContainerError, ProviderContainer},
    provider::FutureProvider,
};

static BATTERY: FutureProvider<u8, ()> =
    FutureProvider::new("battery", |_| Box::pin(async { Ok(25) }));

fn main() -> Result<(), ContainerError> {
    let mut c = ProviderContainer::new();
    assert_eq!(c.read(&BATTERY)?, AsyncValue::Loading);

    // この例は即座に完了するため、手動で 1 回進めればよい。
    let mut cx = Context::from_waker(Waker::noop());
    let report = c.poll_async(&mut cx);
    assert!(report.refresh.is_success() && report.failures.is_empty());
    assert_eq!(c.read(&BATTERY)?, AsyncValue::Data(25));
    Ok(())
}
```

取得処理が `Err(e)` を返すと状態は `AsyncValue::Error(e)` になります。
結果も同期と同じ経路で保存・通知され、`watch` している側には次の読み取りや購読中の再計算で反映されます。
実際の I/O 待ちには実行環境が渡す `Context` を使います。
`AsyncNotifierProvider` では、`with_async_notifier` で状態を書き込むと実行中の処理が停止します。
別の非同期処理に置き換えるには `run_async_notifier` を使います。
[非同期の依存追跡・再起動の例](src/async_runtime/PHASE9.md)と
[非同期 Notifier のテスト](tests/async_providers.rs)も参照してください。

このライブラリは [`no_std + alloc`](src/lib.rs) で動作します。上の例は PC 上での実行を想定しています。
ベアメタル環境ではヒープアロケータが必要です。コンテナは 1 つのタスクが所有し、
別コアから操作するときは所有タスクにメッセージを送ります。
