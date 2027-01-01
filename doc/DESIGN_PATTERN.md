# `statecraft-core` デザインパターン解説（DESIGN PATTERNS）

`statecraft-core` がどのようにして **「デバイス間の疎結合」「中間不整合（Glitch）のないリアルタイム同期」「`RefCell` 再入パニックの防止」「実機と単体テストの両立」** を実現しているのかを、ベースとなっている **5つのデザインパターン** と UML 図・具体例で解説します。

> 実際の API の使い方は [HOW_TO_USE.md](./HOW_TO_USE.md)、内部実装の詳細は [ARCHITECTURE.md](./ARCHITECTURE.md) を参照してください。

---

## 目次

1. [全体マップ：5つのパターンの役割分担](#全体マップ5つのパターンの役割分担)
2. [パターン 1：Observer ＋ Mediator（Pub/Sub）パターン](#1-observer--mediatorpubsubパターン)
3. [パターン 2：Push-Pull リアクティブパターン（Fine-grained Signals）](#2-push-pull-リアクティブパターンfine-grained-signals)
4. [パターン 3：RAII スコープガード ＋ Deferred Flush（遅延イベントキュー）パターン](#3-raii-スコープガード--deferred-flush遅延イベントキューパターン)
5. [パターン 4：Dependency Injection（DI）/ Service Locator パターン](#4-dependency-injectiondi-service-locator-パターン)
6. [パターン 5：Type Erasure（型消去）＋ 関数ポインタ（VTable）復元パターン](#5-type-erasure型消去-関数ポインタvtable復元パターン)
7. [まとめ：1回の状態変更で5つのパターンが連携する流れ](#まとめ1回の状態変更で5つのパターンが連携する流れ)

---

## 全体マップ：5つのパターンの役割分担

| # | デザインパターン | 解決する課題 | `statecraft-core` の主な担当型 |
| --- | --- | --- | --- |
| **1** | **Observer ＋ Mediator (Pub/Sub)** | 入力（UART・センサー）と出力（PWM・画面）が直接参照し合う密結合をなくす | `ProviderScope`, `ScopeRef` (`REF`), `Consumer`, `SubscriptionStore` |
| **2** | **Push-Pull リアクティブ (Signals)** | ダイヤモンド依存での二重計算や一瞬の不正値出力（Glitch）を防ぐ | `DependencyGraph`, `ElementStatus` (`Dirty` / `Check`), `ProviderContainer` |
| **3** | **RAII Guard ＋ Deferred Flush** | コールバック内からの再入（Re-entrancy）による借用パニックと購読解除漏れを防ぐ | `ScopeWriteGuard`, `BusyGuard`, `ScopeEvents`, `ConsumerHandle` |
| **4** | **Dependency Injection (DI)** | `static mut` グローバル変数を排除し、実機の静的配置と単体テストのモック差し替えを両立する | `static Provider<T>`, `StaticProviderScope`, `ProviderOverride` |
| **5** | **Type Erasure ＋ 関数ポインタ復元** | 異なる型 `T` の状態や `Consumer` を単一のマップに格納しつつ型安全に再計算する | `ErasedElement`, `ProviderElement<T>`, `EnsureUpToDateFn`, `ErasedConsumer` |

---

## 1. Observer ＋ Mediator（Pub/Sub）パターン

### 解決したい課題（アンチパターン）

組み込みや UI アプリで素朴に処理を書くと、**入力側が出力側を直接呼び出す密結合**になりがちです。

```rust
// ❌ アンチパターン：入力側（UART受信）がすべての出力デバイスを知っている密結合コード
fn on_uart_speed_packet(rpm: u16, pwm: &mut MotorPwm, oled: &mut OledDisplay, led: &mut WarningLed) {
    pwm.set_duty(rpm);
    oled.draw_rpm(rpm);
    if rpm >= 2500 {
        led.turn_on();
    }
    // 新しい出力デバイス（ブザーやロガー）が増えるたびに入力側の引数を全部書き換える必要がある！
}
```

これを解決するため、`statecraft-core` は **Observer パターン（変更通知）** の間に **`ProviderScope` / `REF` という Mediator（仲介者）** を挟み、`static` な Provider のアドレス（`ProviderId`）を「トピック（チャンネル名）」として使う Pub/Sub 構造をとっています。

### UML クラス図

```mermaid
classDiagram
    class UartService {
        <<Publisher>>
        +on_speed_command(rpm)
    }

    class ScopeRef {
        <<MediatorHandle>>
        +set(provider, next)
        +read(target)
        +mount(consumer) ConsumerHandle
    }

    class ProviderScope {
        <<Mediator>>
        -container : RefCell~ProviderContainer~
        -consumers : RefCell~BTreeMap~
        -events : ScopeEvents
    }

    class StaticProvider {
        <<TopicKey>>
        +MOTOR : NotifierProvider
        +USB_VBUS : StateProvider
        +id() ProviderId
    }

    class Consumer {
        <<interface>>
        +update(cref)*
    }

    class MotorPwmConsumer {
        <<Observer>>
        -applied_duty : u16
        +update(cref)
    }

    class OledConsumer {
        <<Observer>>
        +update(cref)
    }

    UartService --> ScopeRef : 1. 状態を更新するだけ
    UartService ..> StaticProvider : キーとして指定
    ScopeRef --> ProviderScope : 参照
    ProviderScope o-- Consumer : 2. 変化時に一括通知
    Consumer <|.. MotorPwmConsumer
    Consumer <|.. OledConsumer
    MotorPwmConsumer ..> StaticProvider : cref.watch で購読
    OledConsumer ..> StaticProvider : cref.watch で購読
```

### わかりやすい具体例（ミニ自動車のモーター＆警告表示）

入力側（`uart`）と出力側（`MotorPwm` / `OLED`）は互いの型も存在も一切知りません。ブザーやテレメトリ送信を後から追加しても、`uart` のコードは1文字も変更不要です。

```rust
use statecraft_core::prelude::*;

// 【共有トピック（状態定義）】
#[state_provider]
pub fn target_rpm() -> u16 { 0 }

#[state_provider]
pub fn usb_connected() -> bool { false }

// 【仲介者（Mediator）】
static SCOPE: StaticProviderScope = StaticProviderScope::new();
pub static REF: ScopeRef<'static> = SCOPE.scope_ref();

// 【出力側 Observer 1：モーター PWM ドライバ】
struct MotorPwm {
    duty: u16,
}

impl Consumer for MotorPwm {
    fn update(&mut self, cref: &mut ConsumerRef<'_>) {
        // 必要な状態を watch するだけで自動追従する
        let rpm = cref.watch(&TARGET_RPM);
        let usb = cref.watch(&USB_CONNECTED);
        self.duty = if usb { 0 } else { rpm };
    }
}

// 【入力側 Publisher：UART 受信処理】
fn on_uart_speed_packet(rpm: u16) {
    // 誰がこの値を見ているか一切知らなくてよい！
    REF.set(&TARGET_RPM, rpm);
}
```

* **実装ファイル**：[scope_ref.rs](../src/scope/scope_ref.rs)、[consumer.rs](../src/scope/consumer.rs)、[subscription_store.rs](../src/subscription/subscription_store.rs)

---

## 2. Push-Pull リアクティブパターン（Fine-grained Signals）

### 解決したい課題（アンチパターン）

単純な Observer パターンを多段に繋ぐ（純粋な Push 型）と、**ダイヤモンド依存（1つの状態から2つの派生状態を経由して合流する構造）** で重大な問題が起きます。

たとえばミニ自動車で、`BATTERY_MV`（電圧）から以下の2つを計算して最終的な `SAFE_PWM` を決めているとします：
1. `IS_LOW_BATTERY`（電圧 < 3200mV なら緊急停止フラグ `true`）
2. `COMPENSATED_DUTY`（電圧低下分を補うため PWM デューティ比を引き上げる計算）

純粋な Push 型で電圧が `3700mV -> 3000mV` に急落すると：
1. 先に `COMPENSATED_DUTY` だけが更新された瞬間に `SAFE_PWM` が1回目の再計算を行い、**「まだ `IS_LOW_BATTERY == false`（古い値）なのに、補正で引き上げられた高デューティ比」が一瞬だけモーターに出力される（Glitch / ヒゲ状の誤作動）** 危険があります。
2. 直後に `IS_LOW_BATTERY == true` が届いて `SAFE_PWM` が2回目の再計算を行い `0` になります（無駄な二重計算）。

これを防ぐため、`statecraft-core` は SolidJS Signals や Salsa と同じ **「汚れフラグの通知は Push、実際の再計算は Pull」** という2段階アルゴリズムを採用しています。

### UML 状態遷移図（`ElementStatus` の4状態）

```mermaid
stateDiagram-v2
    [*] --> Uninitialized : 初回登録
    Uninitialized --> Clean : 初回 build 完了

    Clean --> Dirty : 直接の親が変化した (1ホップ目)
    Clean --> Check : 2ホップ以上の上流が変化した

    Check --> Dirty : 親を Pull 検証した結果、親の値が実際に変化した
    Check --> Clean : 親を Pull 検証した結果、親の値は不変だった (Early Cutoff!)

    Dirty --> Clean : 再 build 完了
```

### UML シーケンス図（ダイヤモンド依存の Glitch-free 解決）

```mermaid
sequenceDiagram
    participant App as 入力 (REF.set)
    participant Root as BATTERY_MV
    participant Left as IS_LOW_BATTERY
    participant Right as COMPENSATED_DUTY
    participant Leaf as SAFE_PWM
    participant Dev as MotorPwmConsumer

    App->>Root: set(3000mV)
    Note over Root,Leaf: 【Push フェーズ】再計算はせず、フラグだけを伝播
    Root->>Left: 直接の子を Dirty にマーク
    Root->>Right: 直接の子を Dirty にマーク
    Left->>Leaf: 孫以降を Check にマーク
    Right->>Leaf: (すでに Check)

    Note over Root,Leaf: 【Pull フェーズ】購読中の SAFE_PWM から上流を先に検証
    Leaf->>Left: Check 検証のため親1を Pull
    Left-->>Leaf: 再 build (false -> true) → Leaf を Dirty 昇格
    Leaf->>Right: Check 検証のため親2を Pull
    Right-->>Leaf: 再 build (電圧補正値更新)
    Note over Leaf: 両親が最新に揃ってから 1回だけ build! (出力 = 0)

    Note over Leaf,Dev: 【Flush フェーズ】全ノード収束後に Consumer を1回だけ更新
    Leaf->>Dev: Consumer::update() (最初から 0 だけが渡る・Glitch なし!)
```

### わかりやすい具体例（Early Cutoff と Glitch-free）

```rust
use statecraft_core::prelude::*;

#[state_provider]
fn battery_mv() -> u16 { 3700 }

// 親1：3200mV 未満かどうか（3700 -> 3600 の変化では false のまま変わらない！）
#[provider]
fn is_low_battery(ref_: &mut Ref) -> bool {
    ref_.watch(&BATTERY_MV) < 3200
}

// 親2：1000mV 単位の電圧レベル（3700 -> 3600 でも 3 のまま変わらない！）
#[provider]
fn voltage_tier(ref_: &mut Ref) -> u16 {
    ref_.watch(&BATTERY_MV) / 1000
}

// 合流ノード（ダイヤモンドの頂点）
#[provider]
fn safe_pwm(ref_: &mut Ref) -> u16 {
    if ref_.watch(&IS_LOW_BATTERY) {
        0
    } else {
        ref_.watch(&VOLTAGE_TIER) * 500
    }
}
```

* **ケースA（Early Cutoff）**：`BATTERY_MV` が `3700 -> 3600` に変わると、`IS_LOW_BATTERY`（`Dirty`）と `VOLTAGE_TIER`（`Dirty`）は再評価されますが、結果がどちらも前回と同じ（`false` と `3`）なので、**`SAFE_PWM` は `Check` からそのまま `Clean` に戻り、`safe_pwm` 関数自体が1回も実行されません**。
* **ケースB（Glitch-free）**：`BATTERY_MV` が `3600 -> 2900` に急落すると、両親が両方とも最新値に更新されたあとで **`SAFE_PWM` が1回だけ計算**され、中間状態の不正値が `Consumer` に漏れることは絶対にありません。

* **実装ファイル**：[engine.rs](../src/container/engine.rs)

---

## 3. RAII スコープガード ＋ Deferred Flush（遅延イベントキュー）パターン

### 解決したい課題（アンチパターン）

シングルスレッド／ベアメタル向けに `RefCell` で内部可変性を実現するとき、一番起きやすい致命的バグが **「コールバック内からの再入（Re-entrancy）による二重借用パニック」** です。

```rust
// ❌ アンチパターン：コンテナを borrow_mut() したままリスナーを直接呼んでしまう
fn bad_set(&self, val: u16) {
    let mut container = self.container.borrow_mut(); // ← ① 外側の可変借用開始
    container.update_value(val);
    for listener in &container.listeners {
        // もし listener の中で `REF.set(...)` や `emergency_stop()` を呼ぶと、
        // もう一度 `self.container.borrow_mut()` が走って即座に BorrowMutError で panic!!
        listener(val);
    }
} // ← ① ここでようやく解放されるのでは遅い！
```

`statecraft-core` は、Rust の **RAII（`Drop` トレイトによる自動後処理）** と **Deferred Flush（イベントキューへの遅延積み込み）** を組み合わせた **`ScopeWriteGuard`** によってこの問題を解決しています。

### UML クラス図（RAII ガード群）

```mermaid
classDiagram
    class ScopeWriteGuard {
        <<RAII Transaction Guard>>
        -scope : ScopeInner
        -guard : Option~RefMut_ProviderContainer~
        -busy : Option~BusyGuard~
        +drop()
    }

    class BusyGuard {
        <<RAII Atomic ISR Guard>>
        -flag : AtomicBool
        +acquire(flag) BusyGuard
        +drop()
    }

    class ScopeEvents {
        <<Deferred Event Queue>>
        +dirty_consumers : BTreeSet~ConsumerId~
        +pending_callbacks : VecDeque~Callback~
    }

    class ConsumerHandle~C~ {
        <<RAII Subscription Handle>>
        -scope : ScopeInner
        -id : ConsumerId
        -node : Rc~RefCell_ConsumerNode~
        +drop()
    }

    ScopeWriteGuard *-- BusyGuard : 所有
    ScopeWriteGuard --> ScopeEvents : Drop でロック解放後に flush 起動
    ConsumerHandle --> ScopeWriteGuard : Drop で自動 unsubscribe
```

### UML シーケンス図（2フェーズ・フラッシュと安全な再入）

```mermaid
sequenceDiagram
    participant UART as 入力 (uart.rs)
    participant Guard as ScopeWriteGuard
    participant Container as ProviderContainer
    participant Queue as ScopeEvents キュー
    participant Listener as 異常監視リスナー
    participant PWM as MotorPwmConsumer

    UART->>Guard: REF.set(&BATTERY_MV, 2900)
    activate Guard
    Note over Guard,Container: 【Phase 1】BusyGuard + RefMut ロック保持中
    Guard->>Container: BATTERY_MV と SAFETY_INTERLOCK を更新
    Container->>Queue: pending_callbacks に異常監視リスナーを追加
    Container->>Queue: dirty_consumers に PWM の ConsumerId を追加
    Note over Guard: ScopeWriteGuard::drop 実行 (RefMut と BusyGuard を先に解放)
    deactivate Guard

    Note over Queue,PWM: 【Phase 2】ScopeInner::flush() (ロック未保持！)
    Queue->>Listener: リスナー実行 (locked == true)
    activate Listener
    Note right of Listener: ロック解放済みなので再入 OK！
    Listener->>Guard: REF.read(MOTOR.notifier()).emergency_stop()
    activate Guard
    Guard->>Container: MOTOR = 0 に更新 (is_flushing == true のため外側ループに合流)
    Guard->>Queue: dirty_consumers に PWM の ID を統合 (BTreeSet)
    deactivate Guard
    deactivate Listener

    Queue->>PWM: Consumer::update() を 1回だけ実行 (duty = 0)
```

### わかりやすい具体例（再入安全 ＆ `Drop` による自動解放）

```rust
use statecraft_core::prelude::*;

#[test]
fn reentrant_emergency_stop_and_raii_cleanup() {
    let scope = ProviderScope::new();
    let ref_ = scope.scope_ref();

    // ① リスナーの中から同じ `ref_` を使って別 Provider を書き換えても絶対にパニックしない！
    let _safety_sub = ref_.listen(&SAFETY_INTERLOCK, move |_prev, &locked| {
        if locked {
            ref_.read(MOTOR.notifier()).emergency_stop(); // ← 安全に再入できる
        }
    });

    // ② ConsumerHandle も RAII パターン：スコープを抜けて drop されると自動で購読解除される
    {
        let _diag_screen = ref_.consumer(|cref| {
            let _status = cref.watch(&DIAGNOSTIC_STATUS); // auto_dispose な Provider
        });
        assert!(ref_.exists(&DIAGNOSTIC_STATUS));
    } // ← ここで `_diag_screen` が Drop され、DIAGNOSTIC_STATUS のキャッシュも自動破棄される！

    assert!(!ref_.exists(&DIAGNOSTIC_STATUS));
}
```

* **実装ファイル**：[provider_scope.rs](../src/scope/provider_scope.rs)（`ScopeWriteGuard`, `BusyGuard`, `flush`）、[consumer.rs](../src/scope/consumer.rs)（`ConsumerHandle::drop`）

---

## 4. Dependency Injection（DI）/ Service Locator パターン

### 解決したい課題（アンチパターン）

マイコン開発では `static mut ADC_VALUE: u16 = 0;` のようなグローバル変数に状態を直接置きがちですが、これには2つの大きな弱点があります。
1. **単体テスト同士がグローバル変数を奪い合って干渉する**（並列テストで壊れる）。
2. **実機のハードウェア（I2C センサーや DMA）が繋がっていない PC 上でロジックをテストできない**。

Flutter の **Riverpod** に倣い、`statecraft-core` は **「状態の定義（`static` 変数）」と「状態の実体（`ProviderScope`）」を完全に分離する DI パターン** を採用しています。

### UML クラス図（「定義」と「実体スコープ」の分離）

```mermaid
classDiagram
    class StaticProviderDef {
        <<ProviderDefinition>>
        +I2C_TEMP : FutureProvider
        +THERMAL_ALERT : Provider
        -meta : ProviderMeta
        +id() ProviderId
        +build(ref_) State
        +override_with_data(val) ProviderOverride
    }

    class FirmwareStaticScope {
        <<ProductionScope>>
        +SCOPE : StaticProviderScope
        +REF : ScopeRef
    }

    class UnitTestLocalScope {
        <<TestScope>>
        +scope : ProviderScope
    }

    class ProviderOverride {
        <<MockOverride>>
        -target_id : ProviderId
        -mock_builder : Builder
    }

    FirmwareStaticScope ..> StaticProviderDef : 本番の build ロジックを使用
    UnitTestLocalScope ..> StaticProviderDef : 同じ ProviderId で参照
    UnitTestLocalScope *-- ProviderOverride : I2C_TEMP だけモック値に差し替え
    StaticProviderDef ..> ProviderOverride : 生成
```

### わかりやすい具体例（実機コードを1行も変えずにセンサー異常をテストする）

```rust
use statecraft_core::prelude::*;

// 1. 本番用：実機では I2C バスから非同期で温度を読む Provider（値はここには保存されない！）
#[future_provider]
pub async fn i2c_temp_c() -> Result<i16, &'static str> {
    // read_tmp102_over_i2c().await
    Ok(25)
}

// 2. 本番用：温度に応じた過熱保護判定ロジック
#[provider]
pub fn fan_duty_percent(ref_: &mut Ref) -> u8 {
    match ref_.watch_ref(&I2C_TEMP_C) {
        AsyncValue::Data(&t) if t >= 80 => 100, // 80℃以上でファン全開
        AsyncValue::Data(&t) if t >= 50 => 50,
        AsyncValue::Data(_) => 0,
        AsyncValue::Error(_) => 100,            // センサー故障時もフェイルセーフで全開！
        AsyncValue::Loading => 0,
    }
}

// 3. PC 上でのユニットテスト：実機 I2C なしで正常系・過熱系・故障系を完全に独立テスト！
#[test]
fn test_thermal_protection_without_hardware() {
    // 85℃ のモックを注入した独立スコープを作成
    let hot_scope = ProviderScope::with_overrides([
        I2C_TEMP_C.override_with_data(85),
    ]);
    assert_eq!(hot_scope.read(&FAN_DUTY_PERCENT), 100);

    // 30℃ のモックを注入した別スコープ（hot_scope とは一切干渉しない）
    let cool_scope = ProviderScope::with_overrides([
        I2C_TEMP_C.override_with_data(30),
    ]);
    assert_eq!(cool_scope.read(&FAN_DUTY_PERCENT), 0);
}
```

* **実装ファイル**：[base.rs](../src/provider/base.rs)、[override_provider.rs](../src/provider/override_provider.rs)、[provider_scope.rs](../src/scope/provider_scope.rs)

---

## 5. Type Erasure（型消去）＋ 関数ポインタ（VTable）復元パターン

### 解決したい課題（アンチパターン）

`ProviderContainer` の中には、`u16`、`bool`、`&'static str`、`AsyncValue<ImuData, Error>` など**あらゆる異なる型 `T` の状態キャッシュ**を1つの `BTreeMap` にまとめて保存する必要があります。

ここで単純に `Box<dyn Any>` に入れて型を消去しただけだと、次の壁にぶつかります：
* 外から `REF.read(&MOTOR)` と呼ばれたときは、引数 `&'static NotifierProvider<Motor>` が型 `u16` を持っているので `downcast_ref::<u16>()` で取り出せます。
* **しかし、依存グラフの更新中（パターン2）は `ProviderId`（ただの `usize` 番号）しか分かりません！** 元の型 `T` が分からないまま「この `ProviderId` のノードを型 `T` として再ビルドして新旧比較（`PartialEq`）せよ」と命令するにはどうすればよいでしょうか？

これを解決するのが、Rust の ECS（Bevy 等）や非同期ランタイム（`RawWakerVTable`）でも使われる **「型消去トレイト ＋ 型 `T` を焼き込んだ関数ポインタの保持」** パターンです。

### UML クラス図

```mermaid
classDiagram
    class ProviderPointerManager {
        -entries : BTreeMap~ProviderId_ProviderPointer~
    }

    class ProviderPointer {
        -element : Box~ErasedElement~
        +typed~T~() Option~ProviderElement_T~
        +ensure_up_to_date_fn() EnsureUpToDateFn
    }

    class ErasedElement {
        <<interface>>
        +status() ElementStatus*
        +invalidate()*
        +mark_check()*
        +ensure_up_to_date_fn() EnsureUpToDateFn*
        +as_any() Any*
    }

    class ProviderElement~T~ {
        <<Concrete Typed Cache>>
        -cached : Option~T~
        -comparator : Comparator~T~
        -builder : ElementBuilder~T~
        +ensure_up_to_date_fn() EnsureUpToDateFn
    }

    ProviderPointerManager *-- ProviderPointer
    ProviderPointer *-- ErasedElement
    ErasedElement <|.. ProviderElement~T~
```

### わかりやすい具体例（型を知らない箱が「自分の更新関数」を覚えている仕組み）

エッセンスだけを抜き出すと、以下のような非常にシンプルかつ強力な Rust イディオムになっています。

```rust
use core::any::Any;

// 1. 型パラメータを持たない共通の関数ポインタ型
type RebuildFn = fn(&mut Container, usize);

// 2. 型を消去してマップに入れるためのトレイト
trait ErasedSlot {
    fn as_any(&self) -> &dyn Any;
    fn rebuild_fn(&self) -> RebuildFn; // ← 「自分の型 T で再計算する関数」を返す！
}

// 3. 具体的な型 T を持つ実体スロット
struct TypedSlot<T> {
    value: T,
    compute: fn() -> T,
}

// 型 T が確定しているジェネリック関数（コンパイル時に T ごとに実体化される）
fn rebuild_typed<T: PartialEq + 'static>(container: &mut Container, id: usize) {
    // ここでは T が分かっているので安全に downcast して比較・再計算できる！
    let _ = (container, id);
}

impl<T: PartialEq + 'static> ErasedSlot for TypedSlot<T> {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn rebuild_fn(&self) -> RebuildFn {
        // 型 T を焼き込んだ関数ポインタを返す！
        rebuild_typed::<T>
    }
}

struct Container {
    slots: Vec<Box<dyn ErasedSlot>>,
}

impl Container {
    // ID（usize）しか分からなくても、元の型 T の再計算＆比較ロジックを呼び出せる！
    fn update_by_id(&mut self, id: usize) {
        let f = self.slots[id].rebuild_fn();
        f(self, id);
    }
}
```

`statecraft-core` ではこのパターンを2箇所で活用しています：
1. **`ErasedElement` / `ensure_element_up_to_date::<T>`**（[erased.rs](../src/element/erased.rs)）：`ProviderId` だけから任意の型 `T` の Provider を再ビルド・比較・通知するために使用。
2. **`ErasedConsumer` / `ConsumerNode<C>`**（[consumer.rs](../src/scope/consumer.rs)）：`MotorPwmConsumer` やクロージャなど、それぞれ型の異なる `Consumer` を単一の `BTreeMap<ConsumerId, Rc<RefCell<dyn ErasedConsumer>>>` で一括管理・更新するために使用。

---

## まとめ：1回の状態変更で5つのパターンが連携する流れ

最後に、`REF.set(&BATTERY_MV, 2900)` を1行呼んだ裏側で、5つのパターンがどうバトンを繋いでいるかを振り返ります。

```mermaid
flowchart LR
    Step1["1. DI パターン: static アドレスで対象スコープの実体を特定"]
    Step2["2. RAII ガード開始: ScopeWriteGuard と BusyGuard で安全にロック"]
    Step3["3. Push-Pull & 型消去: Dirty/Check と関数ポインタで Glitch-free 再計算"]
    Step4["4. Observer + Mediator: 更新対象の ConsumerId を ScopeEvents へ集約"]
    Step5["5. RAII Drop & Deferred Flush: ロック解放後に Consumer::update を1回実行"]

    Step1 --> Step2 --> Step3 --> Step4 --> Step5
```

1. **DI パターン**により、`&BATTERY_MV` のアドレスをキーとして現在の `ProviderScope`（実機なら `SCOPE`、テストならローカル `scope`）内のキャッシュを特定します。
2. **RAII パターン**により、`ScopeWriteGuard` がアトミックな `BusyGuard` と `RefMut` を取得してトランザクションを開始します。
3. **Push-Pull パターン**と **Type Erasure パターン**により、`Dirty` / `Check` で依存グラフを辿りながら型消去された各ノードを関数ポインタ経由で過不足なく1回ずつ再計算します。
4. **Observer ＋ Mediator パターン**により、値が変わった Provider を監視していた `ConsumerId` が `ScopeEvents.dirty_consumers`（`BTreeSet`）に集約されます。
5. **RAII `Drop` ＋ Deferred Flush パターン**により、`ScopeWriteGuard` がスコープを抜けた瞬間にロックをすべて解放し、安全な状態で各デバイスの `Consumer::update` を一括実行してリアルタイム同期が完了します。
