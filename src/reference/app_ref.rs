use alloc::{
    collections::{BTreeMap, btree_map::Entry},
    rc::Rc,
};
use core::{
    ops::{Deref, DerefMut},
    task::Context,
};

use crate::{
    async_runtime::AsyncPollReport,
    container::{ContainerError, ProviderContainer},
    provider::{ProviderBase, ProviderId, ReadableProvider},
    subscription::Subscription,
};

use super::AppRefTarget;

/// アプリのイベント処理から Provider にアクセスする。
pub struct AppRef<'a> {
    container: &'a mut ProviderContainer,
    watched: BTreeMap<ProviderId, Subscription>,
    on_change: Option<Rc<dyn Fn()>>,
}

impl<'a> AppRef<'a> {
    pub fn new(container: &'a mut ProviderContainer) -> Self {
        Self {
            container,
            watched: BTreeMap::new(),
            on_change: None,
        }
    }

    /// `watch` した Provider の状態が変わったときに `on_change` を呼ぶ。
    /// 登録した購読は、返した [`WatchedAppRef`] が破棄されるまで有効。
    pub fn with_on_change(
        container: &'a mut ProviderContainer,
        on_change: impl Fn() + 'static,
    ) -> WatchedAppRef<'a> {
        let mut app = Self::new(container);
        app.on_change = Some(Rc::new(on_change));
        WatchedAppRef(app)
    }

    /// Provider の現在値または `.notifier()` の操作型を取得する。
    pub fn read<Q: AppRefTarget>(&mut self, target: Q) -> Result<Q::Value<'_>, ContainerError> {
        target.resolve(self.container)
    }

    /// Provider の現在値または `.notifier()` の操作型を取得する。
    /// [`Self::with_on_change`] で作った場合は、状態を読む Provider も購読する。
    pub fn watch<Q: AppRefTarget>(&mut self, target: Q) -> Result<Q::Value<'_>, ContainerError> {
        target.register_watch(self)?;
        self.read(target)
    }

    /// 値を複製せず、その場で現在の状態を借用する。
    pub fn read_ref<P: ReadableProvider>(
        &mut self,
        provider: &'static P,
    ) -> Result<&P::State, ContainerError> {
        self.container.read_ref(provider)
    }

    /// 状態を複製せず、[`Self::watch`] と同じ方法で購読して現在値を借用する。
    pub fn watch_ref<P: ReadableProvider>(
        &mut self,
        provider: &'static P,
    ) -> Result<&P::State, ContainerError> {
        self.watch_state(provider)?;
        self.read_ref(provider)
    }

    pub fn listen<P, F>(
        &mut self,
        provider: &'static P,
        callback: F,
    ) -> Result<Subscription, ContainerError>
    where
        P: ReadableProvider,
        F: FnMut(Option<&P::State>, &P::State) + 'static,
    {
        self.container.listen(provider, callback)
    }

    pub fn unsubscribe(&mut self, subscription: &Subscription) -> bool {
        self.container.unsubscribe(subscription)
    }

    pub fn invalidate<P: ProviderBase>(&mut self, provider: &'static P) -> bool {
        self.container.invalidate(provider)
    }

    pub fn refresh<P>(&mut self, provider: &'static P) -> Result<P::State, ContainerError>
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        self.container.refresh(provider)
    }

    /// 実行環境の `Context` で、登録済みの Future と Stream を進める。
    pub fn poll_async(&mut self, cx: &mut Context<'_>) -> AsyncPollReport {
        self.container.poll_async(cx)
    }

    pub(super) fn watch_state<P: ReadableProvider>(
        &mut self,
        provider: &'static P,
    ) -> Result<(), ContainerError> {
        let Some(on_change) = &self.on_change else {
            return Ok(());
        };
        if let Entry::Vacant(entry) = self.watched.entry(provider.id()) {
            let on_change = Rc::clone(on_change);
            let subscription = self.container.listen(provider, move |_, _| on_change())?;
            entry.insert(subscription);
        }
        Ok(())
    }
}

/// [`AppRef::with_on_change`] で登録した `watch` の購読期間を管理する。
pub struct WatchedAppRef<'a>(AppRef<'a>);

impl<'a> Deref for WatchedAppRef<'a> {
    type Target = AppRef<'a>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for WatchedAppRef<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Drop for WatchedAppRef<'_> {
    fn drop(&mut self) {
        for subscription in self.0.watched.values() {
            self.0.container.unsubscribe(subscription);
        }
    }
}
