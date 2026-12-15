/// 非同期 Provider の状態。再読み込み中も以前の値またはエラーを保持する。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AsyncValue<T, E> {
    /// まだ結果がない初回読み込み。
    Loading,
    /// 非同期処理の成功結果。
    Data(T),
    /// 非同期処理の失敗結果。
    Error(E),
    /// 明示的な invalidate による再読み込み。
    Refreshing(Result<T, E>),
    /// watch している依存 Provider の変更による再読み込み。
    Reloading(Result<T, E>),
}

impl<T, E> AsyncValue<T, E> {
    /// 初回読み込みまたは再読み込み中か。
    pub fn is_loading(&self) -> bool {
        matches!(
            self,
            Self::Loading | Self::Refreshing(_) | Self::Reloading(_)
        )
    }

    /// 明示的な invalidate による再読み込み中か。
    pub fn is_refreshing(&self) -> bool {
        matches!(self, Self::Refreshing(_))
    }

    /// 依存 Provider の変更による再読み込み中か。
    pub fn is_reloading(&self) -> bool {
        matches!(self, Self::Reloading(_))
    }

    pub fn has_value(&self) -> bool {
        self.value().is_some()
    }

    pub fn has_error(&self) -> bool {
        self.error().is_some()
    }

    /// 現在保持している成功値。再読み込み中も以前の値を返す。
    pub fn value(&self) -> Option<&T> {
        self.last_result()?.ok()
    }

    /// 現在保持しているエラー。再読み込み中も以前のエラーを返す。
    pub fn error(&self) -> Option<&E> {
        self.last_result()?.err()
    }

    /// 最後に確定した結果。初回読み込み中はまだ結果がない。
    pub fn last_result(&self) -> Option<Result<&T, &E>> {
        match self {
            Self::Loading => None,
            Self::Data(value) => Some(Ok(value)),
            Self::Error(error) => Some(Err(error)),
            Self::Refreshing(result) | Self::Reloading(result) => Some(result.as_ref()),
        }
    }

    /// 保持中の成功値だけを変換し、読み込み状態とエラーを引き継ぐ。
    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> AsyncValue<U, E> {
        match self {
            Self::Loading => AsyncValue::Loading,
            Self::Data(value) => AsyncValue::Data(f(value)),
            Self::Error(error) => AsyncValue::Error(error),
            Self::Refreshing(result) => AsyncValue::Refreshing(result.map(f)),
            Self::Reloading(result) => AsyncValue::Reloading(result.map(f)),
        }
    }
}

impl<T, E> From<Result<T, E>> for AsyncValue<T, E> {
    fn from(result: Result<T, E>) -> Self {
        match result {
            Ok(value) => Self::Data(value),
            Err(error) => Self::Error(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;

    use super::AsyncValue;

    #[test]
    fn map_transforms_data_and_preserves_async_state() {
        type State = AsyncValue<u32, &'static str>;

        let loading = State::Loading;
        assert!(loading.is_loading());
        assert_eq!(loading.value(), None);
        assert_eq!(loading.error(), None);
        assert_eq!(loading.map(u64::from), AsyncValue::Loading);

        let data = State::from(Ok(42));
        assert!(data.has_value());
        assert_eq!(data.value(), Some(&42));
        assert_eq!(data.map(|n| n > 40), AsyncValue::Data(true));

        let failure = State::from(Err("timeout"));
        assert!(failure.has_error());
        assert_eq!(failure.error(), Some(&"timeout"));
        assert_eq!(failure.map(u64::from), AsyncValue::Error("timeout"));

        let refreshing: AsyncValue<u32, &'static str> = AsyncValue::Refreshing(Ok(42_u32));
        assert!(refreshing.is_loading());
        assert!(refreshing.is_refreshing());
        assert!(!refreshing.is_reloading());
        assert_eq!(refreshing.value(), Some(&42));
        assert_eq!(refreshing.last_result(), Some(Ok(&42)));
        assert_eq!(
            refreshing.map(|n| n.to_string()),
            AsyncValue::Refreshing(Ok("42".into()))
        );

        let reloading = AsyncValue::<u32, &'static str>::Reloading(Err("old error"));
        assert!(reloading.is_loading());
        assert!(!reloading.is_refreshing());
        assert!(reloading.is_reloading());
        assert_eq!(reloading.error(), Some(&"old error"));
        assert_eq!(reloading.last_result(), Some(Err(&"old error")));
        assert_eq!(
            reloading.map(u64::from),
            AsyncValue::Reloading(Err("old error"))
        );
    }
}
