use alloc::{boxed::Box, rc::Rc, vec::Vec};

use super::KeepAliveLink;

pub(crate) struct LifecycleScope {
    dispose_callbacks: Vec<Box<dyn FnOnce()>>,
    cancel_callbacks: Vec<Box<dyn FnMut()>>,
    resume_callbacks: Vec<Box<dyn FnMut()>>,
    keep_alive_token: Option<Rc<()>>,
}

impl LifecycleScope {
    pub(crate) const fn new() -> Self {
        Self {
            dispose_callbacks: Vec::new(),
            cancel_callbacks: Vec::new(),
            resume_callbacks: Vec::new(),
            keep_alive_token: None,
        }
    }

    pub(crate) fn on_dispose(&mut self, callback: impl FnOnce() + 'static) {
        self.dispose_callbacks.push(Box::new(callback));
    }

    pub(crate) fn on_cancel(&mut self, callback: impl FnMut() + 'static) {
        self.cancel_callbacks.push(Box::new(callback));
    }

    pub(crate) fn on_resume(&mut self, callback: impl FnMut() + 'static) {
        self.resume_callbacks.push(Box::new(callback));
    }

    pub(crate) fn keep_alive(&mut self) -> KeepAliveLink {
        let token = self.keep_alive_token.get_or_insert_with(|| Rc::new(()));
        KeepAliveLink::new(Rc::clone(token))
    }

    pub(crate) fn is_kept_alive(&self) -> bool {
        self.keep_alive_token
            .as_ref()
            .is_some_and(|token| Rc::strong_count(token) > 1)
    }

    pub(crate) fn cancel(&mut self) {
        for callback in &mut self.cancel_callbacks {
            callback();
        }
    }

    pub(crate) fn resume(&mut self) {
        for callback in &mut self.resume_callbacks {
            callback();
        }
    }
}

impl Drop for LifecycleScope {
    fn drop(&mut self) {
        for callback in self.dispose_callbacks.drain(..) {
            callback();
        }
    }
}
