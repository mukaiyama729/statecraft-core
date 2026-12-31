# `statecraft-core` アーキテクチャ解説

`#![no_std]` + `alloc` で動作するリアクティブ状態管理ライブラリ **`statecraft-core`** が、どのように状態と依存関係を管理し、`Consumer` を介して複数デバイスや UI をリアルタイムかつ不整合なく（Glitch-free に）同期しているかを解説します。

---

## 1. 全体像：3層構造と4つのコア設計

1. **「定義（`static` Provider）」と「状態実体（`ProviderScope` / `ProviderContainer`）」の完全分離**
   - `static` な Provider 変数は「計算ロジック」と「自身のメモリアドレス（`ProviderId`）」だけを持ち、状態の値は一切保持しません。
   - 実際の状態キャッシュはすべて `ProviderScope`（内部の `ProviderContainer`）に格納されます。実機では `static SCOPE` + `pub static REF` として静的配置しつつ、単体テストではローカルな `ProviderScope::with_overrides` で完全に独立・モック差し替えできます。
2. **マクロによる型安全な `*Handle` 生成と統一 `read` ディスパッチ**
   - 関数や `impl` にマクロを付けるだけで `static` Provider と専用操作ハンドル（`*Handle`）が生成され、`REF.read(&P)`（値）、`REF.read(P.notifier())`（操作ハンドル）、`REF.read(P.future()).await`（非同期解決）の単一 API でアクセスできます。
3. **`Dirty` / `Check` 2段階マーキングによる Glitch-free 依存解決**
   - `build` 実行中の `ref_.watch` / `select` を動的に追跡して双方向依存グラフを構築し、ダイヤモンド依存でも中間不整合を起こさず最小回数だけ再計算します。
4. **`Consumer` と2フェーズ・フラッシュによるリアルタイム出力同期**
   - 状態更新が完了し内部ロック（借用）を解放した直後に `Consumer` を一括実行することで、再入（Re-entrancy）パニックゼロかつ1トランザクション1回実行でハードウェア出力や画面を同期します。

```mermaid
flowchart TB
    subgraph CompileTime["1. コンパイル時 (statecraft-macros)"]
        Macro["属性マクロ (#[provider] / #[notifier] 等)"]
        StaticDef["static PROVIDER 定義 + 専用 *Handle 型"]
        Macro --> StaticDef
    end

    subgraph EngineLayer["2. コアエンジン層 (ProviderContainer)"]
        PM["ProviderPointerManager (ProviderId -> 型消去キャッシュ)"]
        DG["DependencyGraph (watch / select 双方向グラフ)"]
        AD["AsyncTaskDriver (Future / Stream 世代管理 & Waker 起床)"]
        SS["SubscriptionStore (変更通知コールバック)"]
    end

    subgraph ScopeLayer["3. スコープ & Consumer 層 (ProviderScope / pub static REF)"]
        WR["ScopeRef / REF (read / set / run イベントループ)"]
        SE["ScopeEvents (dirty_consumers 集合 / pending_callbacks)"]
        CS["Consumer / ConsumerHandle (PWM・GPIO・画面への自動同期)"]
    end

    StaticDef -- "メモリアドレス = ProviderId" --> PM
    StaticDef -- "build 中に依存エッジ登録" --> DG
    WR -- "BusyGuard + ScopeWriteGuard" --> PM
    PM -- "グラフ収束後に通知" --> SS
    SS -- "ConsumerId を集約登録" --> SE
    SE -- "借用解放後に再入安全フラッシュ" --> CS
    AD -- "Waker 起床 & 自動コミット" --> PM
```

---

## 2. マクロ展開の仕組み（`statecraft-macros`）

`macros/` クレートはコンパイル高速化のため外部クレート（`syn` / `quote`）に依存せず、標準の `TokenStream` を直接解析して展開します。

### 2.1 関数マクロ（`#[provider]`, `#[state_provider]`, `#[future_provider]`, `#[stream_provider]`）

1. 引数なし関数も `fn(&mut Ref<'_>) -> ...` の統一ファクトリシグネチャに揃えるラッパー関数を生成します。
2. 関数名を `SCREAMING_SNAKE_CASE` に変換した `static` Provider 変数を生成します（`auto_dispose` 指定時は `.auto_dispose()` をチェーン）。
3. 非同期系では、生の戻り値 `T` の `Result<T, Infallible>` ラップや、`StreamEmitter<T, E>` 引数からの `StreamProvider::from_emitter` 変換を自動で行います。

### 2.2 Notifier マクロ（`#[notifier]`, `#[async_notifier]`, `#[stream_notifier]`）

`impl` ブロック内の `build` の戻り値型から状態型を推論してトレイトを自動実装するとともに、第2引数に `*NotifierContext<Self>` を取るメソッドを検出し、**`ctx` 引数を省略した同名転送メソッドを持つ `<Type>Handle`** を生成します。

```rust
// `REF.read(MOTOR.notifier()).set_target_rpm(4000)` と呼べる理由（展開イメージ）
pub struct MotorControllerHandle<'a, __N: Notifier>(NotifierContext<'a, __N>);

impl<'a> MotorControllerHandle<'a, MotorController> {
    pub fn set_target_rpm(&mut self, target: u16) -> u16 {
        let __logic = self.0.logic();
        __logic.set_target_rpm(&mut self.0, target)
    }
}
```

---

## 3. アドレスベース `ProviderId` と型消去キャッシュ

### 3.1 `ProviderMeta` と `_unique_addr: UnsafeCell<u8>`

すべての Provider は内部に `ProviderMeta` を持ち、**その `static` 変数のメモリアドレス（`usize`）そのものを `ProviderId` として使用**します（ハッシュ計算も連番カウンタも不要な O(1) 識別）。

```rust
pub struct ProviderMeta {
    name: &'static str,
    auto_dispose: bool,
    _unique_addr: UnsafeCell<u8>,
}
```

一度も書き換えない `UnsafeCell<u8>` を含めている理由は2つあります。
1. **`static` 宣言の強制**：誤って `const P: Provider<i32>` と書くと参照箇所ごとに一時アドレスが変わってしまいますが、`UnsafeCell` が `Freeze` を無効化するため `const` 昇格がコンパイルエラーで防止されます。
2. **アドレス統合（ICF）の抑止**：LTO 等の最適化で同一内容の2つの `static` Provider が同一アドレスに統合されるのを防ぎ、必ず固有の `ProviderId` を保証します。

### 3.2 型消去 `ProviderElement<T>` と型復元ポインタ

`ProviderContainer` は任意の型 `T` の要素を `BTreeMap<ProviderId, Box<dyn ErasedElement>>` で一元管理します。
- 外からの読み取り時は、`&'static P`（`P::State = T`）の型情報を使って `Any::downcast_ref::<ProviderElement<T>>()` で安全に復元します。
- 依存グラフ内部の再計算時は、`ProviderId` しか分からない状態でも元の型 `T` で再ビルドできるよう、`ErasedElement::ensure_up_to_date_fn()` が **`T` を焼き込んだ関数ポインタ `ensure_element_up_to_date::<T>`** を返します。

---

## 4. 動的依存グラフと Glitch-free 更新エンジン

### 4.1 動的なエッジ記録と循環依存検出

`build` 実行中に `Ref` のメソッドが呼ばれた瞬間に、`DependencyGraph`（双方向マップ `dependencies` / `dependents`）へエッジが記録されます。
- **`watch` / `watch_ref`**：無条件エッジ（上流が `prev != next` で変化するたび対象）。
- **`select`**：フィルタ付きエッジ（`selector(&next) != cached` が成立したときのみ対象）。
- **`read` / `read_ref`**：エッジを記録せず現在値のみ取得。

再ビルド直前には毎回前回の外向きエッジをクリアして張り直すため、`if` 分岐による依存先の切り替えにも自動追従します。また、ビルド中は親チェーン `BuildFrame` をスタック上で辿り、`A -> B -> A` の循環を即座に `ContainerError::CircularDependency` として検知します。

### 4.2 `Dirty` / `Check` 2段階マーキングによる更新フロー

ダイヤモンド依存（`ROOT -> LEFT, RIGHT -> COMBINED`）での二重再計算や中間不整合（Glitch）を防ぐため、各要素は `Uninitialized` / `Clean` / `Check` / `Dirty` の4状態を持ちます。

```mermaid
stateDiagram-v2
    [*] --> Uninitialized : 初回登録
    Uninitialized --> Clean : 初回 build
    Clean --> Dirty : 直接の依存先が変化 / invalidate
    Clean --> Check : 2ホップ以上の上流が変化
    Check --> Dirty : 上流を検証し、直接の依存先が実際に変化した
    Check --> Clean : 上流を検証した結果、直接の依存先は不変 (Early Cutoff!)
    Dirty --> Clean : 再 build 完了
```

上流の値が変化（`Comparator` が `true`）したときの更新は次の順序で進みます（`src/container/engine.rs`）：

1. **条件判定とマーキング**：`matching_dependents`（`select` 条件もここで評価）で条件を満たした**直接の子を `Dirty`**、**孫以降をすべて `Check`** にマークします。
2. **Lazy Pull と Eager Push の使い分け**：誰も購読していない派生 Provider は次回 `read` されるまで `Dirty`/`Check` のまま遅延評価し、購読中（`Consumer` や `listen` がある）の Provider だけを即座に最新化します。
3. **上流優先の検証（Early Cutoff & Glitch-free）**：
   - `Check` ノードは自分をビルドする前に直接の依存先をすべて評価します。
   - 途中の親で値が吸収されて変化しなかった場合（例：`85 / 20 == 4` → `81 / 20 == 4`）、子は `Check` からそのまま `Clean` に戻り再ビルドをスキップします（**Early Cutoff**）。
   - ダイヤモンド依存では `LEFT` と `RIGHT` の両方が最新化されたあとで `COMBINED` が **1回だけ** 再ビルドされます（**Glitch-free**）。
4. **通知の一括フラッシュ**：全ノードの再計算が収束した最後に `notification_queue` から順番に通知を発火します。

---

## 5. `ProviderScope`・`REF`・`Consumer` によるリアルタイム同期の仕組み

`src/scope/` モジュールは、コアエンジン `ProviderContainer` の上に **「デバイス間の疎結合なリアルタイム同期」** と **「自動ライフサイクル管理」** を構築します。

### 5.1 役割分離と統一 `read` セレクタ（`ScopeReadTarget`）

- **`Provider`（状態導出）** は純粋に状態を計算・キャッシュする中間ノードであり、**`Consumer`（状態消費）** は HAL ペリフェラル（PWM・GPIO・SPI 画面など）の所有権（`&mut self`）を持って物理出力へ反映する末端（葉）ノードです。
- `REF.read(target)` は `ScopeReadTarget` トレイトにより、`&P` なら `P::State`、`P.notifier()` なら `*Handle`、`P.future()` なら `ResolveFuture` へとコンパイル時に分岐します。

### 5.2 2フェーズ・フラッシュ（`ScopeWriteGuard` と `BusyGuard`）

`pub static REF: ScopeRef<'static> = SCOPE.scope_ref();` を別ファイルから直接 `use` して安全に呼び出せるよう、`ScopeInner` は内部アクセスをアトミックフラグ `BusyGuard`（`AtomicBool`）で保護したうえで、**「エンジンの更新（Phase 1）」と「Consumer・コールバックの実行（Phase 2）」を分離**しています。

```mermaid
sequenceDiagram
    participant App as 入力側 (uart.rs 等)
    participant Guard as ScopeWriteGuard + BusyGuard
    participant Engine as ProviderContainer
    participant Events as ScopeEvents (BTreeSet / VecDeque)
    participant Dev as Consumer (出力デバイス)

    App->>Guard: REF.read(MOTOR.notifier()).set_target_rpm(2400)
    activate Guard
    Note over Guard,Engine: Phase 1: BusyGuard & RefMut 保持中
    Guard->>Engine: MOTOR 更新 & 依存グラフ収束
    Engine->>Events: dirty_consumers.insert(id) / pending_callbacks 追加
    Guard->>Engine: RefMut と BusyGuard を先に解放！
    deactivate Guard

    Note over Events,Dev: Phase 2: ScopeInner::flush() (コンテナ未借用・再入安全)
    loop キューが空になるまで
        Events->>App: 1. pending_callbacks 実行 (内部からの REF 再入OK)
        Events->>Dev: 2. dirty_consumers から取り出して Consumer::update 実行
        Dev->>Engine: watch / select の瞬間だけ短時間ロックして最新値取得
        Events->>Engine: 3. ランナー未接続なら即実行可能な非同期タスクを1ラウンド進行
    end
```

この2フェーズ設計により、以下の3つが同時に保証されます。
1. **`Consumer` の Glitch-free 1回同期**：複数の監視対象が同時に変わっても `dirty_consumers` は `BTreeSet<ConsumerId>` のため1回に集約され、全状態が揃ったあとでデバイス出力が1回だけ更新されます。
2. **完全な再入（Re-entrancy）安全性**：Phase 2 ではロックが解放されているため、`listen` コールバックや `Consumer` 内から `REF.read(MOTOR.notifier()).emergency_stop()` を呼んでも借用競合が起きず、`is_flushing` フラグによって外側の `flush()` ループへ安全に合流します。
3. **ISR 競合からのメモリ保護**：万が一 Phase 1 の更新途中に割り込み（ISR）が不正に `REF` を叩いた場合は、`RefCell` に触れる前に `BusyGuard` が即座に検知して未定義動作（メモリ破壊）を防ぎます。

### 5.3 オーバーラップ購読張り替えと `Drop` 自動解放

`Consumer` の更新時（`ConsumerNode::update`）には、**①旧購読リストを退避（まだ解除しない）→ ②`update` を実行して新購読を登録 → ③最後に旧購読を一括 `unsubscribe`** という順序を取ります。
これにより、継続して `watch` している `auto_dispose` Provider のリスナー数が一瞬 `0` になって誤破棄されるのを防ぎつつ、分岐変更で使われなくなった Provider だけを即座に解放します。また、`ConsumerHandle` 自体が `Drop` されると全購読が解除され、関連する `auto_dispose` 状態が連鎖解放されます。

---

## 6. 非同期・ストリームの自動駆動と `auto_dispose`

### 6.1 `AsyncTaskDriver` と `REF.run().await` / Auto-Flush

非同期・ストリーム系 Provider は初回ビルド時に `BoxFuture` / `BoxStream` を世代番号付きで `AsyncTaskDriver` に登録し、即座に `AsyncValue::Loading` を返します。

- **非同期ランタイム接続時（`REF.run().await`）**：
  - `RunAsync` が `runner_waker` を登録し、アイドル時は `Poll::Pending`（CPU 0% / `WFI` スリープ）で待機します。
  - 新しいタスクが `spawn` された瞬間（`notify_spawned`）またはハードウェア I/O の `Waker` が発火した瞬間に起床し、全アクティブタスクを1遷移ずつ公平にラウンドロビン進行（`poll_async_round`）させ、その都度 `Consumer` をフラッシュします。
- **ランナー未接続時（Auto-Flush）**：
  - `REF.run()` が動いていない同期コードや単体テストでは、`ScopeInner::flush()` の末尾で即実行可能なタスクを自動的にラウンドロビン進行させるため、手動のステップ呼び出しなしで最新値へ到達します。
- **自動キャンセル**：上流依存の変化や `invalidate`、破棄が起きた瞬間、`async_driver.cancel(id)` により古い進行中タスクは即 `Drop` され、遅延到着データによる上書き（レースコンディション）を防ぎます。

### 6.2 `auto_dispose` の連鎖解放条件

`auto_dispose == true` かつ `keep_alive == false` の Provider は、**「リスナー数 == 0」かつ「下流の依存 Provider 数 == 0」** になった瞬間に、非同期タスクのキャンセル・`on_dispose` フックの逆順（LIFO）実行・キャッシュ破棄を行います。さらにグラフから自身のノードを除去した結果、上流の `auto_dispose` Provider も参照者ゼロになれば上流へ遡って連鎖的に解放されます。

---

## 7. ファイルマップ

| レイヤ | 主要ファイル | 役割 |
| --- | --- | --- |
| **マクロ展開** | `macros/src/{lib,expand_provider,expand_notifier}.rs` | 7種の属性マクロ解析と `static` Provider / `*Handle` 生成 |
| **Provider・セレクタ** | `src/provider/{base,selector,notifier,async_notifier,stream_notifier}.rs` | アドレス `ProviderId`、`.notifier()` / `.future()` セレクタ、各種 Provider |
| **依存参照・グラフ** | `src/reference/provider_ref.rs`, `src/dependency/{graph,edge}.rs` | `Ref`（`watch` / `select` / `read`）、双方向依存グラフ、循環検出 |
| **要素・更新エンジン** | `src/element/{element,erased}.rs`, `src/container/{engine,provider_container}.rs` | 型消去 `ProviderElement<T>`、`Dirty`/`Check` 解決、`auto_dispose` 連鎖解放 |
| **非同期・購読** | `src/async_support/{driver,stream,async_value}.rs`, `src/subscription/{subscription_store,watcher}.rs` | `AsyncTaskDriver`（`Waker` 起床・世代管理）、`StreamEmitter`、`AsyncWatcher` |
| **スコープ & Consumer** | `src/scope/{provider_scope,scope_ref,consumer}.rs` | `ProviderScope`、`ScopeRef`（`pub static REF`）、`RunAsync`、2フェーズ同期、`Consumer` / `ConsumerHandle` |
