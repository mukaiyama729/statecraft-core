# 全体像

```mermaid
classDiagram
    ProviderContainer *-- ProviderPointerManager : 状態を管理
    ProviderContainer *-- DependencyGraph : 依存辺とselect条件を管理
    ProviderContainer *-- SubscriptionStore : 購読を管理
    ProviderContainer *-- AsyncTaskDriver : Future / Streamタスクを駆動・世代管理
    ProviderContainer ..> ReadableProvider : 読む・生成・変更する

    ReadableProvider <|.. Provider : 派生状態 (T)
    ReadableProvider <|.. StateProvider : 可変プリミティブ状態 (T)
    ReadableProvider <|.. NotifierProvider : ロジック付き状態 (T)
    ReadableProvider <|.. FutureProvider : 非同期単発状態 (AsyncValue)
    ReadableProvider <|.. AsyncNotifierProvider : 非同期ロジック付き状態 (AsyncValue)
    ReadableProvider <|.. StreamProvider : 非同期ストリーム状態 (AsyncValue)
    ReadableProvider <|.. StreamNotifierProvider : ストリーム＋ロジック状態 (AsyncValue)

    NotifierReadable <|.. NotifierProvider
    NotifierReadable <|.. AsyncNotifierProvider
    NotifierReadable <|.. StreamNotifierProvider

    ProviderPointerManager *-- ProviderPointer : ProviderIdごと
    ProviderPointer *-- ErasedElement : 型消去して保持
    ProviderElement ..|> ErasedElement : 実装

    ReadableProvider ..> Ref : build時に渡す
    Ref *-- BuildContext
    BuildContext --> ProviderContainer : watch / select / read / spawn
    BuildContext --> BuildFrame : 現在の生成経路 (循環依存検出)
    BuildFrame --> BuildFrame : 親 frame

    AsyncTaskDriver *-- ErasedAsyncTask : FutureTask / StreamTask
    DependencyGraph *-- EdgeCondition : Unconditional / Filtered(select)
    SubscriptionStore *-- Listener : callbackを保持
    SubscriptionStore ..> Subscription : 登録時に返す
    ProviderContainer ..> AsyncWatcher : Waker連携の非同期監視
```

## Provider の種類とマクロ一覧

| 型 | マクロ | 保持する状態型 | 役割 |
| --- | --- | --- | --- |
| `Provider<T>` | `#[provider]` | `T` | `ref.watch` / `ref.select` で他の状態から自動計算される派生状態 |
| `StateProvider<T>` | `#[state_provider]` | `T` | `container.set` / `container.update` で直接変更できる状態 |
| `NotifierProvider<N>` | `#[notifier]` | `N::State` | `container.notifier(&N).action(...)` でロジック経由で更新する同期状態 |
| `FutureProvider<T, E>` | `#[future_provider]` | `AsyncValue<T, E>` | 非同期 `Future` から計算される状態（依存変更時は古いタスクを自動キャンセル） |
| `AsyncNotifierProvider<N>` | `#[async_notifier]` | `AsyncValue<N::Data, N::Error>` | 非同期初期化（`async fn build`）＋非同期/同期アクションを持つ状態 |
| `StreamProvider<T, E>` | `#[stream_provider]` | `AsyncValue<T, E>` | `StreamEmitter` または `PollStream` から連続的に値を購読する状態 |
| `StreamNotifierProvider<N>` | `#[stream_notifier]` | `AsyncValue<N::Data, N::Error>` | ストリーム受信と一時停止・ストリーム切替・手動注入メソッドを併せ持つ状態 |

## 非同期タスク駆動（ベアメタル対応）

- **Embassy / Tokio 等の非同期ランタイム上**: `container.drive_once().await` または `container.resolve(&PROVIDER).await` を呼ぶと、実行中の全 `Future` / `Stream` にランタイムの `Waker` が接続され、全タスクが `Pending` の間はマイコンを省電力スリープ（`WFI`）に入れられます。
- **ランタイムなしのベアメタルメインループ上**: `container.step_async()` を周期呼び出しするだけで、準備完了した非同期タスク・ストリームが順次評価され、下流の `Provider` と `Listener` に Glitch-free で伝播します。
