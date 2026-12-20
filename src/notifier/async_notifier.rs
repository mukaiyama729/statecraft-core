use crate::async_runtime::{AsyncRef, AsyncSource, AsyncValue};

/// Future または Stream を生成し、その結果を状態として公開する Notifier。
pub trait AsyncNotifier: 'static {
    type State: Clone + PartialEq + 'static;
    type Error: Clone + PartialEq + 'static;

    /// 必要なデータを取り出して非同期処理に渡す。
    /// 戻り値が self を借用しないため、実行中も Notifier を操作できる。
    fn build(&mut self, ref_: AsyncRef) -> AsyncSource<Self::State, Self::Error>;

    /// Loading への遷移を含め、依存する Provider や購読者に変更を通知するか決める。
    fn update_should_notify(
        previous: &AsyncValue<Self::State, Self::Error>,
        next: &AsyncValue<Self::State, Self::Error>,
    ) -> bool {
        previous != next
    }
}
