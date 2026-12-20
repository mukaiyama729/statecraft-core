# Examples

`provider_sync` は `AsyncNotifierProvider` の状態を `Provider` がwatchし、Notifierの状態更新が派生ProviderとConsumerへ自動で伝わることを確認します。

リポジトリのルートで次を実行してください。

```sh
cargo run --example provider_sync --features embassy
```

`Counter` は初期値 `10` を返す `AsyncNotifierProvider` です。`DOUBLE` Providerは `ref.watch(&COUNTER)` で状態を読み、値を2倍にします。デモTaskは最初のConsumer表示 `20` を受け取った後、`RuntimeRef::with_async_notifier()` から `Counter::set_count(..., 15)` を呼びます。Notifierの状態が `15` になると `DOUBLE` が自動で `30` に再計算され、Consumerが新しい値を表示します。アプリ処理はContainerの`poll_async`や`flush`を呼びません。

ホスト上の `main` は追加crateなしで例を実行するため、標準ライブラリのWakerを使った小さな実行器を使います。実機ではStateBusとConsumerをEmbassy Taskとして起動する部分に相当します。

## Raspberry PiからJetsonへ状態を送る

`raspi_jetson` は、センサー値をProviderへ反映し、派生した状態を別デバイスへ送る流れを示します。

```sh
cargo run --example raspi_jetson --features embassy
```

構成は次のとおりです。

- Raspberry Pi側の `sensor_task` が `ROTATE_PROVIDER`（`AsyncNotifierProvider<Rpm>`）へRPMを書き込みます。
- `MOVING_PROVIDER` が `ref_.watch(&ROTATE_PROVIDER)` でRPMを読み、1000 RPM以上を `Running`、200 RPM以上を `SlowRunning`、それ未満を `Stopping` に分類します。
- Raspberry Pi側の `MOVING_CONSUMER` は `MOVING_PROVIDER` をwatchします。Consumerの同期callbackは値を `MOVING_STATE_HANDOFF` Signalへ渡します。
- 別Taskの `raspi_transmit_task` はSignalをawaitして値を受け取り、通信層への送信をawaitします。同期callback内では非同期の通信処理を行いません。
- Jetson側の `jetson_receive_task` は `WireState` だけを受信します。ProviderやContainerには依存しません。

例では `embassy_sync::Channel` を通信リンクの代わりに使い、初期RPM 1500から800、100へ変化させます。JetsonからACKを返して一つずつ受信を確認するため、出力は `Running`、`SlowRunning`、`Stopping` の順になります。実機ではChannel部分をUART、CAN、または利用する通信方式の送受信処理に置き換えます。

Consumerの購読と `MOVING_STATE_HANDOFF` Signalはいずれも最新値を保持するため、更新が速いと中間状態がまとめられることがあります。この例ではJetsonからACKを返し、次のRPM更新を受信確認後に行うことで3つの状態を一つずつ表示します。すべてのRPMサンプルや遷移を欠落なく届ける必要がある場合は、最新値のSignalではなくイベントキューやサンプル用リングバッファを使ってください。
