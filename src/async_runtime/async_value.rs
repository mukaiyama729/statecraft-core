/// 非同期 Provider の現在の状態。再起動時は再び `Loading` になる。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AsyncValue<T, E> {
    Loading,
    Data(T),
    Error(E),
}

impl<T, E> AsyncValue<T, E> {
    pub fn is_loading(&self) -> bool {
        matches!(self, Self::Loading)
    }

    pub fn has_value(&self) -> bool {
        matches!(self, Self::Data(_))
    }

    pub fn has_error(&self) -> bool {
        matches!(self, Self::Error(_))
    }

    pub fn value(&self) -> Option<&T> {
        match self {
            Self::Data(value) => Some(value),
            _ => None,
        }
    }

    pub fn error(&self) -> Option<&E> {
        match self {
            Self::Error(error) => Some(error),
            _ => None,
        }
    }

    /// 取得済みの値だけを変換し、待機中とエラーはそのまま引き継ぐ。
    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> AsyncValue<U, E> {
        match self {
            Self::Loading => AsyncValue::Loading,
            Self::Data(value) => AsyncValue::Data(f(value)),
            Self::Error(error) => AsyncValue::Error(error),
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
    use super::AsyncValue;

    #[test]
    fn map_transforms_only_data() {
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
    }
}
