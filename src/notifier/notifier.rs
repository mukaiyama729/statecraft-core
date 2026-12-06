use crate::{container::provider_container::ContainerError, reference::provider_ref::Ref};

pub trait Notifier: 'static {
    // typeを用いる理由はNotifierの実装をする構造体は一つにするため
    // 例：ジェネリクスだと、NotifierImpl
    // がNotifier<bool>とNotifier<i32>を一度に実装できてしまうため
    type State: PartialEq + 'static;

    fn build(&mut self, ref_: &mut Ref<'_>) -> Result<Self::State, ContainerError>;
    fn update_should_notify(previous: &Self::State, next: &Self::State) -> bool {
        previous.ne(next)
    }
}
