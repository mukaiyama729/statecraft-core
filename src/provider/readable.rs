use crate::{container::provider_container::ProviderContainer, provider::base::ProviderBase};

//　シールドクラス
// このファイルのSealedを実装する構造体からのみimplできるようにする
pub(crate) mod sealed {
    pub trait Sealed {}
}

pub trait ReadableProvider: ProviderBase + sealed::Sealed {
    fn mount(&'static self, container: &mut ProviderContainer);
}
