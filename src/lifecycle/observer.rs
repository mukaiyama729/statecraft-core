use core::any::Any;

use crate::{container::ContainerError, provider::ProviderId};

/// Container 内の状態イベントを同期的に受け取る。
pub trait ProviderObserver: 'static {
    /// Provider の初回の状態確定。
    fn did_add(&mut self, _id: ProviderId, _value: &dyn Any) {}

    /// 比較関数が変更と判定した状態更新。
    fn did_update(&mut self, _id: ProviderId, _previous: Option<&dyn Any>, _next: &dyn Any) {}

    /// Provider の Element の破棄。初期化に失敗した Element も含む。
    fn did_dispose(&mut self, _id: ProviderId) {}

    /// 同期的な生成や再計算の失敗。非同期処理の結果は状態イベントとして届く。
    fn did_fail(&mut self, _id: ProviderId, _error: ContainerError) {}
}
