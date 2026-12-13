# Provider の作成から値を読むまで

> **現行の公開 API**　[`ARCHITECTURE.md`](ARCHITECTURE.md) は `ProviderScope`、`Consumer` / `ConsumerRef`、同期・非同期 Provider の使い方を説明します。

## 初期フェーズの実装メモ

以下は依存グラフと Scheduler、`ProviderScope` の導入前の実装記録です。例にある `ProviderContainer` は現在 crate 内部に隠されており、そのまま公開 API として使うことはできません。

この文書では、`Provider` の定義から `ProviderContainer` で初期化・読み込みを行うまでの流れを説明します。`BuildFrame`、`BuildContext`、`Ref` の詳細は [`src/reference/REFERENCE.md`](src/reference/REFERENCE.md) を参照してください。

## 1. Provider と factory を定義する

`Provider<T>` は値そのものではなく、値を作る factory とメタデータを持ちます。factory は関数ポインタなので、キャプチャ付きクロージャではなく関数として定義します。依存読み込みのエラーを返す場合は `Provider::try_new` を使います。

```rust
use crate::{
    container::provider_container::{ContainerError, ProviderContainer},
    provider::functional::Provider,
    reference::provider_ref::Ref,
};

fn make_base(_: &mut Ref<'_>) -> i32 {
    20
}

fn make_total(ref_: &mut Ref<'_>) -> Result<i32, ContainerError> {
    Ok(ref_.read(&BASE)? + 1)
}

static BASE: Provider<i32> = Provider::new("base", make_base);
static TOTAL: Provider<i32> = Provider::try_new("total", make_total);
```

`BASE` と `TOTAL` は `static` として定義します。`Provider::id()` は `&'static self` を受け取り、container はその ID ごとに provider の状態を保持します。

## 2. Container を作り、初期化して値を読む

```rust
fn run() -> Result<i32, ContainerError> {
    let mut container = ProviderContainer::new();

    // listen は登録前に TOTAL を初期化する。
    let subscription = container.listen(&TOTAL, |_, _| {})?;

    // listen で初期化済みなので、ここでは保存値を読める。
    let total = container.read(&TOTAL)?;

    container.unsubscribe(&subscription);
    Ok(total)
}
```

`ProviderContainer` は実行時の状態を保持する入れ物です。`BASE` や `TOTAL` の定義とは別に作成し、使用する provider ごとの値と購読を管理します。上の例では `TOTAL` の factory が `BASE` を読み、結果として `21` が `TOTAL` の状態に保存されます。

## 3. 初期化と依存読み込みの流れ

```mermaid
sequenceDiagram
    participant App as 呼び出し元
    participant C as ProviderContainer
    participant T as TOTAL factory / Ref
    participant B as BASE factory / Ref

    App->>C: ProviderContainer::new()
    App->>C: listen(&TOTAL, callback)
    C->>C: ensure_initialized(TOTAL, parent=None)
    C->>T: Frame TOTAL + BuildContext + Ref を作成
    T->>C: Ref.read(BASE), 親 frame は TOTAL
    C->>C: ensure_initialized(BASE, parent=frame TOTAL)
    C->>B: Frame BASE(parent=TOTAL) + BuildContext + Ref を作成
    B-->>C: 20 を返す
    C->>C: BASE の値を commit
    C-->>T: BASE の値を clone して返す
    T-->>C: 21 を返す
    C->>C: TOTAL の値を commit
    C-->>App: Subscription を返す
    App->>C: read(&TOTAL)
    C-->>App: 保存済みの 21 を clone して返す
```

factory の実行ごとに、その provider 専用の `BuildFrame`、`BuildContext`、`Ref` が作られます。

- `TOTAL` の frame は `owner = TOTAL`、`parent = None` です。
- `Ref::read(&BASE)` はこの frame を親として `BASE` の初期化に渡します。`BASE` の frame は `owner = BASE`、`parent = frame TOTAL` となります。
- `BASE` の frame から親をたどると `BASE → TOTAL` の build 経路になります。経路上にすでにある provider を再度読むと、`CircularDependency` になります。
- `BASE` の factory が終わると、その build 用 frame、context、ref は破棄され、`TOTAL` の factory に処理が戻ります。`Ref::read` は `BASE` の値を clone して返します。
- `TOTAL` の factory が値を返すと、container は `TOTAL` の値を保存します。値が変更された場合は登録済み listener に通知します。

Clean な provider は `ensure_initialized` の循環チェック後に `prepare_build()` が `None` を返すため、factory、frame、context は新たに作られず、保存値が使われます。

## 4. `ensure_initialized` が呼ばれる操作

次の例では、`C` が `A` と `B` を読み、`B` も `A` を読むものとします。

```rust
fn make_a(_: &mut Ref<'_>) -> i32 {
    1
}

fn make_b(ref_: &mut Ref<'_>) -> Result<i32, ContainerError> {
    Ok(ref_.read(&A)? + 10)
}

fn make_c(ref_: &mut Ref<'_>) -> Result<i32, ContainerError> {
    let a = ref_.read(&A)?;
    let b = ref_.read(&B)?;
    Ok(a + b)
}

static A: Provider<i32> = Provider::new("A", make_a);
static B: Provider<i32> = Provider::try_new("B", make_b);
static C: Provider<i32> = Provider::try_new("C", make_c);
```

`ensure_initialized` を呼ぶ経路と、build 用の値が作られる条件は次のとおりです。

| 操作 | `ensure_initialized` | 親 frame | 新しい frame / context / Ref |
| --- | --- | --- | --- |
| `ProviderContainer::new()` | 呼ばれない | — | 作られない |
| `listen(P, ...)` / `listen_with_options(P, ...)` | 呼ばれる | なし (`None`) | P が未初期化または dirty なら作る。Clean なら作らない |
| factory 内の `Ref::read(Q)` | 呼ばれる | 現在の Ref が持つ frame | Q が未初期化または dirty なら作る。Clean なら作らない |
| `read(P)` / `read_ref(P)` | 呼ばれない | — | 作られない |
| `invalidate(P)` | 呼ばれない | — | 作られない。P を dirty にするだけ |
| `refresh(P)` | 呼ばれない | — | invalidate の後に `read` するだけ |

`listen` 系と `Ref::read` は、対象が Clean でも `ensure_initialized` 自体は呼びます。`ensure_initialized` は先に循環を検査し、その後 `prepare_build()` を確認します。Clean ならそこで戻るため、factory を実行する frame / context / Ref は作りません。

### 最初に `listen(&C, ...)` した場合

未初期化状態から `listen(&C, ...)` を実行すると、次の順番で進みます。

1. container が `ensure_initialized(C, None)` を呼び、C の factory 用 frame、context、Ref を作ります。
2. C が `Ref::read(&A)` を呼びます。`ensure_initialized(A, Some(frame C))` が実行され、A は未初期化なので A 用の frame / context / Ref が作られて A の値が保存されます。
3. A の factory が終了すると A の frame / context / Ref は破棄され、C の factory に戻ります。
4. C が `Ref::read(&B)` を呼びます。B も未初期化なので、B 用の frame は `parent = frame C` として作られます。
5. B が `Ref::read(&A)` を呼びます。ここでも `ensure_initialized(A, Some(frame B))` は実行されますが、A はすでに Clean です。循環検査後に cache を使って戻るため、A 用の新しい frame / context / Ref は作られません。
6. B の値を保存して B の factory が終わり、続いて C の値を保存します。それぞれの build 用 frame / context / Ref は、自分の factory が終わると破棄されます。

この時点の frame は、全依存関係を表す木ではなく、その瞬間に実行中の呼び出し経路です。

```text
C factory: Frame C (parent=None)
|-- read(A): Frame A (parent=C)   # Aをbuildして保存、終了後に破棄
`-- read(B): Frame B (parent=C)
    `-- read(A): AはCleanなのでcacheを使う。Aのframeは作らない
```

B の frame の親は C です。先に build した A はすでに factory を終えているため、この経路には含まれません。循環検査はこの実行中の親子経路をたどります。たとえば B が C を読むと、`B → C` の経路に C が見つかり、C の再 build 用 frame を作る前に `CircularDependency(C)` が返ります。

BuildContext は実際に build する provider ごとに新規作成され、親の factory が停止している間に子の context が使われます。子の factory が終わると子の context が破棄され、親の context に戻ります。`BuildFrame` 自体を書き換えるのではなく、子用 frame を作って `parent` で親に結びます。現状 `BuildContext.dependencies` は各 context 作成時に空で、`Ref::read` から追加されることはありません。

### build 後に操作を続けた場合

- `container.read(&C)` は `ensure_initialized` を呼ばず、C の保存値を返します。
- `container.listen(&C, ...)` をもう一度呼ぶと `ensure_initialized(C, None)` は実行されますが、C が Clean なら build は起きません。新しい購読だけが登録されます。
- `container.invalidate(&A)` は A を dirty にするだけで、ensure は実行しません。依存関係の伝播がないため、その後 `listen(&C, ...)` を呼んでも C が Clean なら C は再 build されず、A も dirty のままです。
- `container.invalidate(&C)` の後で `listen(&C, ...)` を呼ぶと、C の ensure が build に進みます。C の factory が `Ref::read(&A)` を呼ぶと、A も dirty なら A の ensure が build に進み、新しい A frame / context / Ref で再計算します。

## 5. 初期フェーズの実装に関する注意

- 公開 `read` / `read_ref` は未初期化 provider を build しません。初回の初期化は、ここで示した `listen` や provider factory 内の `Ref::read` など、`ensure_initialized` を通る経路で発生します。dirty の provider に対する `read` は再 build せず、キャッシュ値を返します。
- `BuildContext` には依存 ID 集合がありますが、現状 `Ref::read` はそこへ ID を追加せず、build 完了時に依存グラフへ登録する処理もありません。そのため、依存先の invalidate によって依存元が自動で再 build される仕組みにはなっていません。
- `lib.rs` では `container`、`provider`、`reference` が非公開 module です。この文書のコード例は crate 内での使用形です。別 crate から利用するには公開 module または再 export が必要です。
- `Ref::watch` は現在ソース上に未実装の状態で存在するため、この文書では実装済みの `Ref::read` を使う流れを扱います。
