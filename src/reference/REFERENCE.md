# BuildFrame・BuildContext・Ref リファレンス

この文書は、provider の factory が使う `Ref` と、その内部実装である `BuildFrame` / `BuildContext` の責務を説明します。アプリ側の読み取り・購読には `ProviderScope` から作る `Consumer` と短命な `ConsumerRef` を使います。

## 役割の一覧

| 型 | 主な責務 | 保持するもの |
| --- | --- | --- |
| `BuildFrame` | いま生成中の provider と、その親の生成経路を表す。祖先に同じ provider があるかを調べ、再帰的な読み込みの循環を検出する。 | 現在の `ProviderId` と親 frame への参照 |
| `BuildContext` | factory 実行中の読み込みに必要なコンテキストを束ねる。 | `ProviderContainer` への可変借用、現在の `BuildFrame` への参照、依存 ID の集合 |
| `Ref` | provider factory が使う読み取り・依存追跡用の窓口。`read` は値を読み、`watch` は値を読み依存を記録する。 | `BuildContext` |

### 型の関係

```mermaid
flowchart LR
    Factory["Provider factory"] -->|"&mut Ref"| Ref
    Ref -->|"所有する"| Context[BuildContext]
    Context -->|"&mut borrow"| Container[ProviderContainer]
    Context -->|"参照する"| Frame["BuildFrame: 現在の provider"]
    Frame -->|"parent"| Parent["親 BuildFrame …"]
    Context -.->|"watch で記録"| Dependencies["依存 ProviderId 集合"]
```

## 生成時の呼び出し順

`BuildFrame` と `BuildContext` は、`ProviderContainer::ensure_initialized` が provider を初期化または再構築するときに作られます。

1. `ensure_initialized` は、親 frame がある場合、その経路に対象 provider の ID が含まれるか確認します。含まれる場合は `ContainerError::CircularDependency(id)` を返して処理を止めます。
2. 対象 provider の `ProviderElement` を取得し、`prepare_build()` で状態を確認します。状態が `Clean` なら factory を実行せず戻ります。`Uninitialized` または `Dirty` なら build に進みます。
3. 対象 provider を `owner` とし、呼び出し元の frame を `parent` とする `BuildFrame` を作ります。その frame とコンテナの可変借用から `BuildContext`、続いて `Ref` を作ります。
4. `Provider::create` が factory を呼び出します。factory 内から `Ref::read` すると、親 frame を引き継いで依存先の初期化・読み込みに進みます。
5. factory が値を返すと、`ensure_initialized` は対象 element に値を保存し、値が変わった場合は購読者に通知します。factory が `Err` を返した場合は `?` によりエラーを呼び出し元へ返し、この保存処理には進みません。

frame は factory 呼び出し中のローカル変数です。入れ子の `Ref::read` が別 provider を build するときは、その frame が親として渡され、経路が積み重なります。factory が終了すると、その build 用 `Ref` と frame は役目を終えます。

### 依存先を読むときのシーケンス

```mermaid
sequenceDiagram
    participant C as ProviderContainer
    participant A as Provider A factory / Ref A
    participant B as Provider B factory / Ref B

    C->>C: ensure_initialized(A, parent=None)
    C->>A: BuildFrame(A) と Ref A を作成
    A->>C: Ref A.read(B)
    C->>C: ensure_initialized(B, parent=frame A)
    C->>B: BuildFrame(B, parent=A) と Ref B を作成
    B->>C: Ref B.read(A)
    C->>C: frame B.contains(A)
    C-->>B: CircularDependency(A)
    Note over A,B: 依存先が循環せず build できた場合は、値を commit して呼び出し元へ戻る
```

## `BuildFrame`: build 経路と循環検出

`BuildFrame` は `src/reference/build_context.rs` で定義される crate 内部の型です。provider の状態や値は保持せず、生成経路だけを表します。

- `owner` はこの frame が表す provider の `ProviderId` です。`owner()` はこの ID を返します。
- `parent` は、現在の provider を読み込むきっかけになった親 frame への借用です。トップレベルから build を始める場合は `None` になり、入れ子の build では直前の frame が親になります。
- `contains(id)` は自分の `owner` から始め、`parent` を順にたどって ID を探します。依存先の初期化前に `ensure_initialized` がこれを呼び、同じ ID が現在の再帰経路にあれば `CircularDependency(id)` を返します。

この検査は build 中の親子経路に対するものです。依存関係グラフを検索しているわけではありません。検査は `prepare_build()` より前に行われるため、対象がすでに `Clean` でも、親 frame の祖先と ID が一致すれば循環エラーになります。一方、`Clean` の provider は `prepare_build()` が `None` を返すため、新しい build frame は作られません。

## `BuildContext`: factory 実行コンテキスト

`BuildContext` も crate 内部の型です。`Ref` が行う読み込みのため、次の値を build の間だけ束ねます。

- `container: &mut ProviderContainer` は、現在のコンテナを可変借用します。この借用を使って `Ref::read` は依存先を読み込みます。factory 実行中、この借用が有効です。
- `frame: &BuildFrame` は、読み込み元 provider とその祖先経路を示します。依存先の読み込み時に循環を検査するために使います。
- `dependencies: BTreeSet<ProviderId>` は、build 中に `watch` した依存 ID を重複なく保持します。`add_dependency(id)` は ID を集合に挿入し、`into_parts(self)` は集合と lifecycle scope を取り出します。

`Ref::watch` と `Ref::watch_family` が依存 ID を記録し、factory が終わると Container が依存グラフを更新します。`Ref::read` と `Ref::read_family` は値を読むだけで、変更による再計算を要求しません。循環検出は依存グラフと、build 中の親子経路の両方で行います。

## `Ref`: provider factory の読み取り窓口

`ProviderFactory<T>` と `TryProviderFactory<T>` は `&mut Ref<'a>` を引数に取ります。`Provider::create` が factory を呼ぶ際に、`ensure_initialized` が作った `Ref` を渡します。

### `provider_id()`

`provider_id()` は `BuildContext` が参照する frame の `owner`、つまり現在 factory を実行している provider の ID を返します。読み込んだ依存先の ID ではありません。

### `read(provider)`

`read` は対象 `Provider<T>` と現在の frame を `ProviderContainer::read_with_parent` に渡します。依存先が未初期化または dirty の場合は必要な build を行い、clean ならキャッシュ値を使います。戻り値はコンテナ内の参照ではなく `T` の所有値です。内部で `Clone` して返すため、factory はコンテナを通じた次の読み込みに進めます。

読み込みが失敗すると `ContainerError` を返します。たとえば祖先経路に同じ provider がある場合の `CircularDependency`、型の不一致を検出した `TypeMismatch`、キャッシュ状態がない場合の `MissingState` があります。factory が `TryProviderFactory` の場合、そのエラーを `Provider::create` と `ensure_initialized` が呼び出し元へ伝播します。

### `watch(provider)`

`watch` は `read` と同じ値を返し、provider の ID を現在の build の依存集合に追加します。次の再計算で `watch` されなくなった依存は外れます。`watch_family` は指定した Family メンバーを同じ方法で追跡します。

## 可視性とライフタイム

- `BuildFrame` と `BuildContext` は `pub(crate)` で、ライブラリ内部の実装型です。生成関数・field も crate 内部からのみ使われます。
- `Ref` と `reference::provider_ref::Ref` のパスは公開されていますが、生成子は crate 内部に限られます。利用側が `Ref` を作るのではなく、provider factory の引数として受け取ります。`ConsumerRef` も公開されていますが、これは `Consumer::build` / `Consumer::with_ref` が短時間だけ渡す別の窓口です。
- `BuildContext<'a>` はコンテナの可変借用と frame への参照を保持し、`Ref<'a>` はその context を所有します。factory に渡される `&mut Ref<'a>` とこれらの借用は build の間に限定され、コンテナをまたいで `Ref` を保持する設計ではありません。

## 公開 API と内部境界

`ProviderContainer` は `ProviderScope` の内部にあり、利用側から直接作成したり mount したりできません。アプリは `scope.consumer()` で Consumer を作り、`Consumer::build` または `Consumer::with_ref` に渡される `ConsumerRef` を通じて `read` / `watch` / `listen` などを行います。Provider factory の `Ref` は factory 実行中だけ使われ、Consumer の `ConsumerRef` はそれぞれの build または event callback の間だけ使われます。

`ConsumerRef::read_ref` が返す借用は、その ConsumerRef の操作中に限られます。scope の非同期処理は `ProviderScope::poll_async` で進めます。

## Embassy task からの利用

[`statecraft-core-embassy`](../../integrations/embassy/README.md) の `ScopeDriver` は、
`ProviderScope` と `Consumer` を所有し、Embassy の task waker を使って
`poll_async` を自動で呼び出します。`build_consumer` は watch set を作り、
`run` の command handler は `with_consumer` で同期的な入力を処理します。
poll report には `AsyncPollReport` と Consumer の dirty 状態が含まれるため、
アプリは再 build や表示更新を別の command として通知できます。

この driver も既存の `ConsumerRef` の短い borrow 境界を保ちます。Embassy から
`ConsumerRef` を直接保持する必要はありません。実行可能な使用例は
[`battery.rs`](../../examples/battery.rs) と
[`async_updates.rs`](../../examples/async_updates.rs) を参照してください。
