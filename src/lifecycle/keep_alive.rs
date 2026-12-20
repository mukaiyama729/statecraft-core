use alloc::rc::Rc;

/// 生成元の build の自動破棄を、閉じるか Drop するまで防ぐ。
#[must_use = "KeepAliveLink を保持している間だけ自動破棄を防ぎます"]
pub struct KeepAliveLink {
    token: Option<Rc<()>>,
}

impl KeepAliveLink {
    pub(crate) fn new(token: Rc<()>) -> Self {
        Self { token: Some(token) }
    }

    /// 保持を解除する。破棄条件は次の flush 境界で再評価される。
    pub fn close(&mut self) {
        self.token.take();
    }

    pub fn is_closed(&self) -> bool {
        self.token.is_none()
    }
}
