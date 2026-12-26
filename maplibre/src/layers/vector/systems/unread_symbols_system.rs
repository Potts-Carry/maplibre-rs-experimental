//! Drops the symbol results that nothing in the map takes.

use std::{borrow::Cow, marker::PhantomData, rc::Rc};

use crate::{
    context::MapContext,
    environment::Environment,
    io::apc::AsyncProcedureCall,
    kernel::Kernel,
    render::eventually::Eventually,
    schedule::system::{System, SystemResult},
    sdf::{provided::ProvidedImagesReport, SymbolLayerTessellated, SymbolPipeline},
    vector::transferables::VectorTransferables,
};

/// Workers send results for every symbol layer of the style, and only [`crate::sdf::SdfPlugin`]
/// takes them. In a map without that plugin they would wait for ever: the map would keep them
/// in memory and take them for something new to draw.
pub struct UnreadSymbolsSystem<E: Environment, T> {
    kernel: Rc<Kernel<E>>,
    phantom_t: PhantomData<T>,
}

impl<E: Environment, T> UnreadSymbolsSystem<E, T> {
    pub fn new(kernel: &Rc<Kernel<E>>) -> Self {
        Self {
            kernel: kernel.clone(),
            phantom_t: PhantomData,
        }
    }
}

impl<E: Environment, T: VectorTransferables> System for UnreadSymbolsSystem<E, T> {
    fn name(&self) -> Cow<'static, str> {
        "unread_symbols_system".into()
    }

    fn run(&mut self, MapContext { world, .. }: &mut MapContext) -> SystemResult {
        let symbols = world.resources.get::<Eventually<SymbolPipeline>>();
        if symbols.is_none() {
            drop(self.kernel.apc().receive(|message| {
                message.has_tag(T::SymbolLayerTessellated::message_tag())
                    || message.has_tag(ProvidedImagesReport::message_tag())
            }));
        }
        Ok(())
    }
}
