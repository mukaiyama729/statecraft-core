# `statecraft-core` 利用ガイド（HOW TO USE）

`statecraft-core` は、Flutter の **Riverpod** に着想を得た、`#![no_std]` + `alloc` 対応のリアクティブ状態管理ライブラリです。ベアメタルマイコン（Embassy や Superloop）上の複数デバイス間の状態連携から標準の `std` アプリケーションまで、疎結合かつ宣言的に記述できます。

> 内部の更新アルゴリズムや同期エンジンの仕組みは [ARCHITECTURE.md](./ARCHITECTURE.md) を参照してください。

---

## 目次

1. [概要とセットアップ](#1-概要とセットアップ)
2. [クイックスタート（複数ファイル・ベアメタル構成）](#2-クイックスタート複数ファイルベアメタル構成)
3. [7種類の Provider リファレンス](#3-7種類の-provider-リファレンス)
4. [`REF`（入力・操作）と `Consumer`（出力・自動追従）の使い分け](#4-ref入力操作と-consumer出力自動追従の使い分け)
5. [依存関係の構築（`Ref`：`watch` / `select` / `read`）](#5-依存関係の構築refwatch--select--read)
6. [非同期・ストリームの自動同期（`AsyncValue` と `REF.run().await`）](#6-非同期ストリームの自動同期asyncvalue-と-refrunawait)
7. [ライフサイクル管理（`auto_dispose`・`on_dispose`・キャッシュ制御）](#7-ライフサイクル管理auto_disposeon_disposeキャッシュ制御)
8. [複雑な状態オブジェクトと高度な型対応](#8-複雑な状態オブジェクトと高度な型対応)
9. [ユニットテスト（モック差し替え）と API 早見表](#9-ユニットテストモック差し替えと-api-早見表)

---

## 1. 概要とセットアップ

### 3つの特徴

1. **`pub static REF` と `Consumer` によるデバイス間の完全な疎結合**
   - 入力側（UART 受信、ボタン、センサー計測など）は `REF` を import して状態を変更するだけ。
   - 出力側（PWM、LED、OLED 表示など）は `Consumer` で必要な状態を `watch` するだけ。デバイス同士が互いの存在を知らないままリアルタイムに連動します。
2. **Glitch-free（中間不整合なし）＆最小限の再計算**
   - 複雑なダイヤモンド依存でも1回の更新につき1回だけ再計算され、計算結果が変わらなければ下流の再計算も自動スキップ（Early Cutoff）されます。
3. **非同期・ストリームの全自動同期**
   - Embassy や Tokio では起動時に `REF.run().await` を1タスク動かすだけで、`Future` や `Stream` の進行から `Consumer` の更新まで全自動で同期されます（アイドル時は CPU 0% で省電力スリープ可能）。ランタイムなしの同期コードやテストでも、即実行可能な非同期処理は自動で進行します。

### セットアップ

```toml
# Cargo.toml（デフォルトで手続きマクロ `macros` が有効）
[dependencies]
statecraft-core = { path = "path/to/statecraft-core" }
```

- ベアメタル（`#![no_std]`）環境では、`embedded-alloc` 等のグローバルアロケータを設定して利用します。
- `use statecraft_core::prelude::*;` で主要な型とマクロを一括インポートできます。

---

## 2. クイックスタート（複数ファイル・ベアメタル構成）

ベアメタルで複数ファイルに分割してデバイス同士を連携させる基本パターンです。

- **入力側（`uart.rs`）**：`Consumer` は不要です。`REF` を `use` して状態を更新します。
- **出力側（`devices.rs`）**：`Consumer`（`Consumer` トレイトの実装または `REF.consumer`）で状態を `watch` し、変化時にハードウェア出力を自動更新します。
- **ルート（`main.rs`）**：実体 `SCOPE` は非公開に隠蔽し、窓口 `pub static REF` だけを公開します。

```rust
// =========================================================================
// [1] src/state.rs : 共有する状態とドメインロジック（pub で公開）
// =========================================================================
pub mod state {
    use statecraft_core::prelude::*;

    #[state_provider]
    pub fn usb_connected() -> bool {
        false
    }

    #[state_provider]
    pub fn max_rpm() -> u16 {
        3000
    }

    pub struct MotorController;

    #[notifier(provider = MOTOR)]
    impl MotorController {
        fn build(&self) -> u16 {
            0
        }

        pub fn set_target_rpm(&self, ctx: &mut NotifierContext<Self>, target: u16) -> u16 {
            let clamped = target.min(ctx.read(&MAX_RPM));
            ctx.set(clamped);
            clamped
        }

        pub fn emergency_stop(&self, ctx: &mut NotifierContext<Self>) {
            ctx.set(0);
        }
    }

    #[provider(auto_dispose)]
    pub fn motor_warning(ref_: &mut Ref) -> &'static str {
        let rpm = ref_.watch(&MOTOR);
        if ref_.watch(&USB_CONNECTED) && rpm > 0 {
            "USB_TETHERED_WARNING"
        } else if rpm >= 2500 {
            "HIGH_RPM"
        } else {
            "OK"
        }
    }
}

// =========================================================================
// [2] src/uart.rs : 【入力側】Consumer 不要！ REF を import して状態を変えるだけ
// =========================================================================
pub mod uart {
    use super::{REF, state::MOTOR};

    pub fn on_speed_command(rpm: u16) {
        // Riverpod と同じ `read(MOTOR.notifier())` で専用ハンドルのメソッドを呼ぶ
        REF.read(MOTOR.notifier()).set_target_rpm(rpm);
    }
}

// =========================================================================
// [3] src/devices.rs : 【出力側】Consumer で状態の変化に自動追従する
// =========================================================================
pub mod devices {
    use statecraft_core::prelude::*;
    use super::{
        REF,
        state::{MOTOR, MOTOR_WARNING, USB_CONNECTED},
    };

    // パターンA：HAL ペリフェラルをフィールドに所有するデバイスは `Consumer` トレイトを実装
    pub struct MotorPwmDevice {
        pub current_duty: u16,
    }

    impl Consumer for MotorPwmDevice {
        fn update(&mut self, cref: &mut ConsumerRef<'_>) {
            // watch 対象が変わった瞬間に自動でここが再実行される
            let usb = cref.watch(&USB_CONNECTED);
            let rpm = cref.watch(&MOTOR);
            self.current_duty = if usb { 0 } else { rpm };
        }
    }

    // パターンB：シンプルな出力や表示はクロージャ版 `REF.consumer(|cref| ...)`
    pub fn mount_oled() -> ConsumerHandle<'static, impl Consumer> {
        REF.consumer(|cref| {
            let warning = cref.watch(&MOTOR_WARNING);
            let _ = warning; // draw_oled(warning);
        })
    }
}

// =========================================================================
// [4] src/main.rs : SCOPE を隠蔽し、窓口 REF だけを pub static で公開
// =========================================================================
use statecraft_core::prelude::*;

static SCOPE: StaticProviderScope = StaticProviderScope::new();
pub static REF: ScopeRef<'static> = SCOPE.scope_ref();

fn main() {
    // 1. 出力デバイスの Consumer をマウント（生きている間ずっとリアルタイム同期）
    let pwm = REF.mount(devices::MotorPwmDevice { current_duty: 0 });
    let oled = devices::mount_oled();

    // 2. 別ファイルの入力処理が状態を更新すると、即座に出力デバイスが自動更新される
    uart::on_speed_command(4000); // MAX_RPM(3000) でクランプされる
    assert_eq!(pwm.with(|d| d.current_duty), 3000);
    assert_eq!(REF.read(&state::MOTOR_WARNING), "HIGH_RPM");

    // 3. USB 接続で PWM 出力が自動的に 0 へインターロックされる
    REF.set(&state::USB_CONNECTED, true);
    assert_eq!(pwm.with(|d| d.current_duty), 0);

    // 4. ConsumerHandle を drop するだけで自動購読解除され、`auto_dispose` な状態も解放される
    drop(oled);
    assert!(!REF.exists(&state::MOTOR_WARNING));
}
```

---

## 3. 7種類の Provider リファレンス

データの性質（同期／非同期／ストリーム）と更新方法に応じて7種類から選びます。関数ベースのマクロは関数名を `SCREAMING_SNAKE_CASE` に変換した `static` 変数を自動生成します。

| マクロ | 生成される型 | 保持される状態型 | 主な用途 |
| --- | --- | --- | --- |
| `#[state_provider]` | `StateProvider<T>` | `T` | `REF.set` / `REF.update` で外から直接書き換える設定値・入力値 |
| `#[provider]` | `Provider<T>` | `T` | 他の Provider から自動計算される読み取り専用の派生状態 |
| `#[notifier]` | `NotifierProvider<N>` | `N::State` | メソッド（ドメインロジック）経由で更新する同期状態 |
| `#[future_provider]` | `FutureProvider<T, E>` | `AsyncValue<T, E>` | 単発の非同期処理（通信・初期化など）から得られる状態 |
| `#[async_notifier]` | `AsyncNotifierProvider<N>` | `AsyncValue<N::Data, N::Error>` | 非同期初期化＋再取得・手動更新メソッドを持つ状態 |
| `#[stream_provider]` | `StreamProvider<T, E>` | `AsyncValue<T, E>` | 連続的に値が流れるストリーム状態（エンコーダ・定期計測など） |
| `#[stream_notifier]` | `StreamNotifierProvider<N>` | `AsyncValue<N::Data, N::Error>` | ストリーム購読＋一時停止・ソース切替・割り込み注入を持つ状態 |

### 3.1 `#[state_provider]`（直接書き換える状態）

```rust
#[state_provider]
pub fn battery_percent() -> u8 {
    85
}

// カスタム名と auto_dispose の指定例
#[state_provider(name = TARGET_TEMP_C, auto_dispose)]
pub fn default_temp() -> i16 {
    25
}
```

- **値の置き換え**：`REF.set(&BATTERY_PERCENT, 90);`（前回と同値なら通知・再計算はスキップ）
- **インプレース変更**：`REF.update(&BATTERY_PERCENT, |b| *b = b.saturating_sub(10));`（`Clone` 不要、任意の戻り値を返せる）

### 3.2 `#[provider]`（自動計算される派生状態）

```rust
#[provider]
pub fn battery_bars(ref_: &mut Ref) -> u8 {
    ref_.watch(&BATTERY_PERCENT) / 20
}
```

### 3.3 `#[notifier]`（メソッドを持つ同期状態）

`build` メソッドで初期値を返し、第2引数に `&mut NotifierContext<Self>` を取るメソッドを定義すると、`REF.read(PROV.notifier()).メソッド名(...)` で直接呼び出せる専用ハンドルが自動生成されます。

```rust
pub struct PidSettings {
    pub step: i32,
}

// フィールドを持つ構造体は `init = 定数式` で初期インスタンスを指定
#[notifier(provider = TARGET_POSITION, init = PidSettings { step: 10 })]
impl PidSettings {
    fn build(&self) -> i32 {
        0
    }

    pub fn step_forward(&self, ctx: &mut NotifierContext<Self>) {
        let delta = self.step;
        ctx.update(|pos| *pos += delta);
    }
}

// 呼び出し：REF.read(TARGET_POSITION.notifier()).step_forward();
```

- **属性オプション**（Notifier 系3種共通）：
  - `#[notifier]`：トレイト実装とハンドルのみ生成（同じ構造体から複数の `static` Provider を手動定義したいときに便利）。
  - `#[notifier(provider)]` / `#[notifier(provider = NAME)]`：`pub static` も同時生成。
  - `init = CONST_EXPR` / `auto_dispose`：初期化式の指定・自動解放の有効化。
- **`NotifierContext` の主なメソッド**：`ctx.state()`、`ctx.set(val)`、`ctx.update(|s| ...)`、`ctx.read(&OTHER)`、`ctx.read(OTHER.notifier())`（別 Notifier の呼び出し）、`ctx.invalidate_self()`。

### 3.4 `#[future_provider]`（単発の非同期状態）

状態型は `AsyncValue<T, E>` になります。3通りのシグネチャに対応しています。

```rust
// ① 依存なし・エラーあり -> FutureProvider<u32, &'static str>
#[future_provider]
async fn init_flash() -> Result<u32, &'static str> {
    Ok(0x1000)
}

// ② 依存なし・失敗なし -> FutureProvider<&'static str, core::convert::Infallible>
#[future_provider]
async fn boot_banner() -> &'static str {
    "Statecraft v0.1"
}

// ③ 他の Provider を watch する場合（同期関数で依存を読んで BoxFuture を返す）
#[future_provider(auto_dispose)]
fn calibrated_sensor(ref_: &mut Ref) -> BoxFuture<Result<u16, &'static str>> {
    let ch = ref_.watch(&SENSOR_CHANNEL);
    Box::pin(async move {
        if ch == 0 { Err("invalid channel") } else { Ok(u16::from(ch) * 100) }
    })
}
```
> 上流の `SENSOR_CHANNEL` が変化すると、実行中の古い `Future` は即座に自動キャンセル（`Drop`）され、新しい `Future` に切り替わります。

### 3.5 `#[async_notifier]`（操作可能な非同期状態）

```rust
pub struct ImuCalibration {
    pub base_bias: i16,
}

#[async_notifier(provider = IMU_CALIB, init = ImuCalibration { base_bias: 10 })]
impl ImuCalibration {
    async fn build(&self) -> Result<i16, &'static str> {
        Ok(self.base_bias + 5)
    }

    /// 一旦 `AsyncValue::Loading` に戻してから非同期更新を実行
    pub fn recalibrate(&self, ctx: &mut AsyncNotifierContext<Self>, delta: i16) {
        let base = self.base_bias;
        ctx.reload_with(async move { Ok(base + delta) });
    }

    /// 現在の `Data` 表示を維持したまま裏で非同期更新を実行
    pub fn refresh_silently(&self, ctx: &mut AsyncNotifierContext<Self>, delta: i16) {
        let base = self.base_bias;
        ctx.spawn(async move { Ok(base + delta) });
    }

    /// タスクをキャンセルして即座に値を確定（他に `set_error` / `set_loading` も利用可）
    pub fn force_offset(&self, ctx: &mut AsyncNotifierContext<Self>, manual: i16) {
        ctx.set_data(manual);
    }
}
```

### 3.6 `#[stream_provider]`（連続データのストリーム状態）

外部クレート不要の `StreamEmitter<T, E>`（`E` 省略時は `&'static str`）を使い、`async`/`await` だけでストリームを記述できます。

```rust
// ① 基本形：emit_data(v).await ごとに1件ずつ Consumer へ自動配信される
#[stream_provider(auto_dispose)]
async fn encoder_ticks(emitter: StreamEmitter<u32>) {
    for tick in [10, 25, 40] {
        emitter.emit_data(tick).await;
    }
}

// ② 他の Provider を watch しつつ StreamEmitter を使う形
#[stream_provider(auto_dispose)]
fn scaled_ticks(ref_: &mut Ref, emitter: StreamEmitter<u32>) -> BoxFuture<()> {
    let scale = u32::from(ref_.watch(&SENSOR_CHANNEL));
    Box::pin(async move {
        emitter.emit_data(10 * scale).await;
    })
}
```
> カスタムポーリング関数やイテレータから `BoxStream` を作る `poll_fn_stream` / `iter_stream` / `async_stream` ヘルパーも利用できます。

### 3.7 `#[stream_notifier]`（制御可能なストリーム状態）

ストリームの購読中に、単発データの割り込み注入・一時停止・ストリームソースの動的切り替えを行えます。

```rust
pub struct UartTelemetry;

#[stream_notifier(provider = UART_TELEMETRY)]
impl UartTelemetry {
    async fn build(&self, emitter: StreamEmitter<u16>) {
        emitter.emit_data(100).await;
    }

    /// ストリームを止めずに単発値を即時反映（`set_error` / `emit_immediate` も継続）
    pub fn inject_packet(&self, ctx: &mut StreamNotifierContext<Self>, packet: u16) {
        ctx.set_data(packet);
    }

    /// 直近のキャッシュ値を保持したままストリームだけを停止
    pub fn pause(&self, ctx: &mut StreamNotifierContext<Self>) {
        ctx.stop_stream();
    }

    /// 新しいストリームへ動的に切り替え（第1引数 true で切替時に Loading を挟む）
    pub fn switch_stream(&self, ctx: &mut StreamNotifierContext<Self>, base: u16) {
        ctx.replace_with_emitter(true, move |emitter| async move {
            emitter.emit_data(base + 1).await;
        });
    }
}
```

> **マクロを使わない定義**：`default-features = false` 環境などでは、`StateProvider::value("count", || 0)` や `Provider::new("doubled", |r| r.watch(&COUNT) * 2).auto_dispose()` のように `const fn` で直接 `static` 定義できます（必ず `const` ではなく `static` にしてください）。

---

## 4. `REF`（入力・操作）と `Consumer`（出力・自動追従）の使い分け

| やりたいこと | 使うもの | 書き方 |
| --- | --- | --- |
| **状態を変更する・今だけ1回読む**<br>（UART 受信、ボタン処理、ADC 記録） | **`REF`** (`ScopeRef`) | 別ファイルで `use crate::REF;` して<br>`REF.set(&P, val)` / `REF.read(N.notifier()).act()` / `REF.read(&P)` |
| **状態の変化に自動で追従させる**<br>（PWM 出力、LED、OLED 表示） | **`Consumer`** (`ConsumerHandle`) | `REF.mount(MyConsumer)` または<br>`REF.consumer(\|cref\| { cref.watch(&P); ... })` |
| **単発コールバック／非同期待機** | `listen` / `AsyncWatcher` | `REF.listen(&P, \|prev, next\| ...)` または<br>`let mut w = REF.watch_async(&P); w.next().await;` |

### `ConsumerRef`（`Consumer` 内で使えるメソッド）

| メソッド | 動作 |
| --- | --- |
| `cref.watch(&P)` | 値を取得し、`P` が変化するたびこの `Consumer` を自動再実行する (`Clone`) |
| `cref.watch_with(&P, \|s\| ...)` | `Clone` なしで `&P::State` を参照しつつ、`P` の変化を購読する |
| `cref.select(&P, \|s\| ...)` | 射影値 `S` が変化したときだけこの `Consumer` を再実行する |
| `cref.listen(&P, \|prev, next\| ...)` | この `Consumer` の寿命に紐づく副作用リスナーを登録する（`Drop` で自動解除） |
| `cref.read(&P)` / `cref.read(P.notifier())` | 再実行の購読をせずに値または Notifier ハンドルを取得する |

> **再入（Re-entrancy）安全**：`REF.listen` や `Consumer` は内部ロック解放後に実行されるため、コールバックの中で `REF.read(MOTOR.notifier()).emergency_stop()` のように別の状態を更新しても借用パニックは起きません。

---

## 5. 依存関係の構築（`Ref`：`watch` / `select` / `read`）

`#[provider]` 等に渡される `ref_: &mut Ref` では、再計算トリガーの粒度を3段階で制御できます。

| メソッド | 依存の記録 | 再計算が起きる条件 | 使い分け |
| --- | --- | --- | --- |
| `ref_.watch(&P)` / `watch_ref(&P)` | する | `P` の値が変化したとき毎回 | 基本のリアクティブ依存（`watch_ref` は `Clone` 不要） |
| `ref_.select(&P, \|s\| ...)` | 条件付き | **`selector(&P)` の結果が前回と変わったときだけ** | 大きな構造体の一部フィールドや閾値条件だけを監視したいとき |
| `ref_.read(&P)` / `read_ref(&P)` | **しない** | `P` が変わっても再計算されない | 再計算時の補正係数など、トリガーにしたくない設定値の参照 |

```rust
#[provider]
fn low_battery_alert(ref_: &mut Ref) -> bool {
    // 他のテレメトリ項目が変わったり、battery が 80 -> 50 に変わっても、
    // `battery < 20` の真偽値が変わらない限り再計算されない！
    ref_.select(&TELEMETRY, |t| t.battery < 20)
}
```
また、`if ref_.watch(&USE_PRIMARY) { ref_.watch(&PRIMARY) } else { ref_.watch(&BACKUP) }` のように分岐が変わると、使われなくなった依存エッジは自動的に解除されます。

---

## 6. 非同期・ストリームの自動同期（`AsyncValue` と `REF.run().await`）

### 6.1 `AsyncValue<T, E>` のパターンマッチ

非同期・ストリーム系 Provider の状態は `AsyncValue<T, E>`（`Loading` / `Data(T)` / `Error(E)`）で表され、`when` で簡潔に分岐できます。

```rust
#[provider]
fn sensor_label(ref_: &mut Ref) -> &'static str {
    ref_.watch_ref(&CALIBRATED_SENSOR).when(
        |&val| if val >= 200 { "HIGH" } else { "NORMAL" },
        |_err| "FAULT",
        || "LOADING",
    )
}
```

### 6.2 Embassy / Tokio 環境での全自動同期（`REF.run().await`）

タイマー待ちや DMA / UART / I2C 通信を含む非同期・ストリーム Provider を使う場合は、**起動時に1つだけ `REF.run().await` タスクを常駐**させます。

```rust
// 1. 起動時に1タスクだけ spawn しておく（アイドル時は WFI 省電力スリープで CPU 0%）
// #[embassy_executor::task]
async fn statecraft_runner() {
    REF.run().await;
}

// 2. 他のタスクでは手動ポーリングは一切不要！ 状態を更新・待機するだけ
// #[embassy_executor::task]
async fn sensor_task() {
    // 特定の非同期 Provider が Loading を抜けるまで待つ場合は `.future()` を read して await
    let result = REF.read(CALIBRATED_SENSOR.future()).await;
    let _ = result;
}
```

- **ランタイムなしの同期コード・単体テスト**：`REF.run().await` を起動していない環境でも、即座に進められる `Future` や `Stream` は状態の読み書き・`Consumer` マウント時に自動で進行（Auto-Flush）するため、手動のステップ実行は不要です。
- **ハードウェア割り込み（ISR）との連携ルール**：ISR の中で直接 `REF` を呼ぶと重い画面描画 `Consumer` 等で割り込み遅延が悪化（または更新中競合パニック）するため、ISR からは `embassy_sync::channel::Channel` / `Signal` や `Atomic` でイベントを送り、通常タスク側で受け取って `REF.set(...)` / `REF.read(...notifier())` を呼んでください。

---

## 7. ライフサイクル管理（`auto_dispose`・`on_dispose`・キャッシュ制御）

- **`auto_dispose`（自動解放と連鎖解放）**：
  - `#[provider(auto_dispose)]` 等を付けると、それを購読していた `Consumer` が `Drop` されるなどして参照者（リスナーおよび下流 Provider）が `0` になった瞬間に、進行中の非同期タスクのキャンセルとキャッシュ破棄が自動で行われます（上流の `auto_dispose` Provider へも連鎖します）。
  - ※ `Consumer` を介さず `REF.read(&AUTO_DISPOSE_PROV)` で単発読み取りだけを行ったキャッシュを一括掃除したい場合は `REF.dispose_unused()` を呼びます。
- **`ref_.on_dispose(|| ...)` と `ref_.keep_alive()`**：
  - `build` 内で `ref_.on_dispose(|| ...)` を登録すると、再ビルド直前や破棄時に逆順（LIFO）でクリーンアップが呼ばれます。
  - `ref_.keep_alive()` を呼ぶと、参照者が `0` になっても `invalidate` されるまでキャッシュを維持します。
- **手動キャッシュ制御**：
  - `REF.invalidate(&P)`：キャッシュを無効化（実行中タスクもキャンセル）し、監視中なら即時再計算、未監視なら次回 `read` まで遅延します。
  - `REF.refresh(&P)`：`invalidate(&P)` して即座に再計算した最新値を取得します。
  - `REF.clear()`：スコープ内の全状態・全タスクをリセットします。

---

## 8. 複雑な状態オブジェクトと高度な型対応

状態の型 `State` に必須な制約は **`'static` のみ**です。`Send` / `Sync` や `Clone`、`PartialEq` がない複雑な型もそのまま扱えます。

### 8.1 状態マシン（`enum`）＋ネスト構造体＋コレクション（`!Clone` 対応）

`Clone` を実装していない複合構造体でも、更新は `ctx.update`（または `REF.update`）、読み取りは `REF.with_ref` / `cref.watch_with` / `ref_.watch_ref` でゼロコピー操作できます。

```rust
use statecraft_core::prelude::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Idle,
    Running { rpm: u16 },
    Fault(u8),
}

// `Clone` 未実装の複雑な状態オブジェクト
#[derive(PartialEq, Debug)]
pub struct DeviceState {
    pub mode: Mode,
    pub temp_c: i16,
    pub fault_log: Vec<u8>,
}

pub struct DeviceStore;

#[notifier(provider = DEVICE)]
impl DeviceStore {
    fn build(&self) -> DeviceState {
        DeviceState { mode: Mode::Idle, temp_c: 25, fault_log: Vec::new() }
    }

    pub fn on_temp(&self, ctx: &mut NotifierContext<Self>, temp: i16) {
        ctx.update(|s| {
            s.temp_c = temp;
            if temp >= 85 {
                s.mode = Mode::Fault(0xE1);
                s.fault_log.push(0xE1);
            }
        });
    }
}

// `select` で Fault かどうかだけを監視（temp_c が変わっても mode が変わらなければ再計算しない）
#[provider]
fn is_fault(ref_: &mut Ref) -> bool {
    ref_.select(&DEVICE, |d| matches!(d.mode, Mode::Fault(_)))
}

// クローンせずに参照読み取り：`REF.with_ref(&DEVICE, |d| d.fault_log.len())`
```

> **粒度設計の目安**：常に整合性を保って同時遷移するフィールド群（上記の `mode` と `fault_log`）は1つの `#[notifier]` にまとめ、更新頻度や責務が独立している値（高速な生センサー値と設定値など）は別々の Provider に分けて下流の `#[provider]` で合成するのが効率的です。

### 8.2 カスタム `Comparator`（`!PartialEq` 型・スパイク通知フィルタ）

`PartialEq` を実装できない型や、変化幅が閾値以上のときだけ下流へ通知したい場合は `new_with_comparator` / `.with_comparator` を使います（**通知すべきときに `true` を返す関数**を指定します）。

```rust
// 1ステップで 5 以上変化したときだけ下流の再計算とリスナー通知を発火する
static FILTERED_ADC: StateProvider<u16> = StateProvider::value("adc", || 500)
    .with_comparator(|prev, next| prev.abs_diff(*next) >= 5);
```
> `!PartialEq` 型を `Notifier` で扱う場合は、マクロを引数なしの `#[notifier]` にし、`pub static HW: NotifierProvider<HwMgr> = NotifierProvider::new_with_comparator("hw", HwMgr, |prev, next| ...);` と定義します。

### 8.3 パニックしない `try_*` API（`ContainerError`）

循環依存などのエラーを `Result<_, ContainerError>` で安全に扱いたい場合は、`REF.try_read(&P)`、ローレベル `ProviderContainer` の `try_set` / `try_update`、`Provider::try_new` + `ref_.try_watch(&P)`、`ctx.try_state()` / `ctx.try_set()` を利用できます。

---

## 9. ユニットテスト（モック差し替え）と API 早見表

### 9.1 `ProviderScope::with_overrides` によるハードウェアモックテスト

本番の Provider 定義を一切書き換えずに、テストごとに独立したローカル `ProviderScope` を作ってセンサーや非同期通信をモック値に差し替えられます。

| メソッド | 用途 |
| --- | --- |
| `PROV.override_with(\|ref_\| ...)` | 任意のモック計算クロージャに差し替える |
| `PROV.override_with_value(val)` | 固定値 `val` に差し替える |
| `ASYNC_PROV.override_with_data(data)` | 非同期・ストリーム系を最初から `AsyncValue::Data(data)` 完了状態でモック化する |
| `STREAM_PROV.override_with_stream(\|ref_\| ...)` | テスト用 `BoxStream`（`iter_stream` 等）に差し替える |

```rust
#[cfg(test)]
mod tests {
    use statecraft_core::prelude::*;

    #[provider]
    fn hardware_adc() -> u16 { 0 }

    #[future_provider]
    async fn i2c_temp() -> Result<i16, &'static str> { Ok(25) }

    #[provider]
    fn health(ref_: &mut Ref) -> &'static str {
        match (ref_.watch(&HARDWARE_ADC), ref_.watch_ref(&I2C_TEMP).value()) {
            (_, None) => "INIT",
            (adc, Some(&t)) if t > 80 || adc < 1000 => "CRITICAL",
            _ => "HEALTHY",
        }
    }

    #[test]
    fn test_health_with_mocks() {
        let scope = ProviderScope::with_overrides([
            HARDWARE_ADC.override_with_value(1650),
            I2C_TEMP.override_with_data(85), // 非同期通信なしで即 Data(85) としてテスト可能
        ]);
        assert_eq!(scope.read(&HEALTH), "CRITICAL");

        scope.override_provider(I2C_TEMP.override_with_data(40));
        assert_eq!(scope.read(&HEALTH), "HEALTHY");
    }
}
```

### 9.2 API クイックリファレンス

#### マクロ属性オプション

| マクロ | オプション | 例 |
| --- | --- | --- |
| `#[provider]` / `#[state_provider]`<br>`#[future_provider]` / `#[stream_provider]` | `auto_dispose`<br>`name = IDENT` | `#[provider(auto_dispose)]`<br>`#[state_provider(name = CFG_PORT)]` |
| `#[notifier]` / `#[async_notifier]`<br>`#[stream_notifier]` | `provider [= IDENT]`<br>`init = CONST_EXPR`<br>`auto_dispose` | `#[notifier(provider = MOTOR)]`<br>`#[async_notifier(provider = IMU, init = Imu { bias: 10 })]` |

#### `ScopeRef`（`REF`） / `ProviderScope` 主要メソッド

| カテゴリ | メソッド | 概要 |
| --- | --- | --- |
| **静的配置・生成** | `StaticProviderScope::new()` + `SCOPE.scope_ref()` | `pub static REF: ScopeRef<'static>` を `const` 定義 |
| | `ProviderScope::new()` / `with_overrides(iter)` | テストやローカル用の独立スコープを生成 |
| **Consumer** | `mount(consumer)` / `consumer(\|cref\| ...)` | 状態変化に自動追従する `Consumer` をマウントし `ConsumerHandle` を返す（`Drop` で自動解除） |
| **統一 `read`** | `read(&P)` / `try_read(&P)` | 状態値を取得 |
| | `read(P.notifier())` | Notifier の専用操作ハンドルを取得 |
| | `read(P.future()).await` | 非同期・ストリーム Provider の `Result<T, E>` 確定を待機 |
| | `with_ref(&P, \|s\| ...)` | `Clone` なしで `&P::State` を一時参照 |
| **更新・購読** | `set(&STATE_P, val)` / `update(&STATE_P, \|s\| ...)` | `StateProvider` を更新 |
| | `listen(&P, cb)` / `watch_async(&P)` | コールバック購読 / 非同期 `AsyncWatcher` の生成 |
| **非同期ランナー** | `run().await` | Embassy / Tokio 上で全非同期・ストリームを `Waker` 連動で自動駆動 |
| **ライフサイクル** | `invalidate(&P)` / `refresh(&P)` / `dispose_unused()` / `clear()` | 再計算・未使用 `auto_dispose` 解放・全初期化 |
