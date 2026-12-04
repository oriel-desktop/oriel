//! `xdg-foreign`, in both its versions: a window of one program taken as
//! the parent of a window of another. A program exports one of its
//! windows and gets a handle, a string it passes on in whichever way; the
//! other imports the handle and puts windows of its own under the window
//! it stands for. This is how the dialogs a portal shows for a program,
//! the file chooser among them, come to belong to the window that asked.
//!
//! The two versions differ only in names and in that the second one
//! makes a mistake of what is not a window an error, so both are done by
//! the same code. A handle is not to be guessed, and stops standing for
//! anything once its window or the export is gone; the windows put under
//! it then go back to having no parent, and the importers are told.

use std::hash::{BuildHasher, RandomState};

use protocols::wayland::WlSurface;
use protocols::xdg_foreign_v1::{
    ZxdgExportedV1, ZxdgExporterV1, ZxdgImportedV1, ZxdgImporterV1, zxdg_exported_v1,
    zxdg_exporter_v1, zxdg_imported_v1, zxdg_importer_v1,
};
use protocols::xdg_foreign_v2::{
    ZxdgExportedV2, ZxdgExporterV2, ZxdgImportedV2, ZxdgImporterV2, zxdg_exported_v2,
    zxdg_exporter_v2, zxdg_imported_v2, zxdg_importer_v2,
};
use protocols::xdg_shell::XdgToplevel;
use wire::{Bind, Object, Resource};

use crate::state::State;

#[derive(Default)]
pub struct Foreign {
    exports: Vec<Export>,
    imports: Vec<Import>,
}

/// A window that was exported, as long as it and the export are there.
struct Export {
    /// The `zxdg_exported` of either version.
    object: Object,
    handle: String,
    toplevel: XdgToplevel,
}

struct Import {
    object: Imported,
    /// Empty once the handle stands for nothing: no handle is.
    handle: String,
    /// The windows put under the exported one through this import.
    children: Vec<XdgToplevel>,
}

#[derive(PartialEq)]
enum Imported {
    V1(ZxdgImportedV1),
    V2(ZxdgImportedV2),
}

impl Imported {
    fn destroyed(&self) {
        match self {
            Imported::V1(imported) => imported.destroyed(),
            Imported::V2(imported) => imported.destroyed(),
        }
    }
}

impl State {
    /// Makes up a handle and, if there is a window, has it stand for
    /// that.
    fn export_window(&mut self, object: &Object, toplevel: Option<XdgToplevel>) -> String {
        // Each of these hashes with a key of its own, which starts out
        // random.
        let random = || RandomState::new().hash_one(0);
        let handle = format!("{:016x}{:016x}", random(), random());
        if let Some(toplevel) = toplevel {
            let (object, handle) = (object.clone(), handle.clone());
            self.xdg_foreign.exports.push(Export {
                object,
                handle,
                toplevel,
            });
        }
        handle
    }

    fn import_window(&mut self, object: Imported, handle: &str) {
        let import = Import {
            object,
            handle: handle.to_string(),
            children: Vec::new(),
        };
        if self.imported_parent(&import).is_none() {
            import.object.destroyed();
        }
        self.xdg_foreign.imports.push(import);
    }

    /// The window an import stands for, while it stands for one.
    fn imported_parent(&self, import: &Import) -> Option<XdgToplevel> {
        let exports = &self.xdg_foreign.exports;
        let export = exports
            .iter()
            .find(|export| export.handle == import.handle)?;
        Some(export.toplevel.clone())
    }

    /// Puts the window of a surface under the window an import stands
    /// for. Returns `false` if the surface is not a window.
    fn adopt(&mut self, object: &Imported, surface: &WlSurface) -> bool {
        let Some(child) = self.toplevel_of_surface(surface) else {
            return false;
        };
        let imports = &self.xdg_foreign.imports;
        let Some(index) = imports.iter().position(|import| import.object == *object) else {
            return true;
        };
        if let Some(parent) = self.imported_parent(&imports[index]) {
            self.xdg_foreign.imports[index].children.push(child.clone());
            self.set_toplevel_parent(&child, Some(parent));
        }
        true
    }

    /// Takes windows that were put under another away from it again,
    /// those that are still there and have not been given another parent
    /// since.
    fn release(&mut self, children: Vec<XdgToplevel>, parent: &XdgToplevel) {
        for child in children {
            let data = self.toplevels.get(&child);
            if data.is_some_and(|data| data.parent.as_ref() == Some(parent)) {
                self.set_toplevel_parent(&child, None);
            }
        }
    }

    /// Ends exports: their handles stand for nothing from then on, and
    /// the imports of them are told so.
    fn end_exports(&mut self, ended: impl Fn(&Export) -> bool) {
        let ended: Vec<Export> = self
            .xdg_foreign
            .exports
            .extract_if(.., |e| ended(e))
            .collect();
        for export in ended {
            let mut children = Vec::new();
            for import in &mut self.xdg_foreign.imports {
                if import.handle == export.handle {
                    import.object.destroyed();
                    // Kept, so that the importer can still use and
                    // destroy it, to no effect.
                    import.handle.clear();
                    children.append(&mut import.children);
                }
            }
            self.release(children, &export.toplevel);
        }
    }

    /// Ends the exports of a window that is going away.
    pub fn unexport(&mut self, toplevel: &XdgToplevel) {
        self.end_exports(|export| export.toplevel == *toplevel);
    }

    fn unimport(&mut self, object: &Imported) {
        let imports = &mut self.xdg_foreign.imports;
        let gone: Vec<Import> = imports.extract_if(.., |i| i.object == *object).collect();
        for import in gone {
            if let Some(parent) = self.imported_parent(&import) {
                self.release(import.children, &parent);
            }
        }
    }
}

impl Bind<ZxdgExporterV1> for State {}
impl Bind<ZxdgImporterV1> for State {}
impl Bind<ZxdgExporterV2> for State {}
impl Bind<ZxdgImporterV2> for State {}

impl zxdg_exporter_v1::Requests for State {
    fn export(
        &mut self,
        _: &ZxdgExporterV1,
        id: ZxdgExportedV1,
        surface: WlSurface,
    ) -> wire::Result {
        let toplevel = self.toplevel_of_surface(&surface);
        let handle = self.export_window(id.object(), toplevel);
        id.handle(&handle);
        Ok(())
    }
}

impl zxdg_exporter_v2::Requests for State {
    fn export_toplevel(
        &mut self,
        this: &ZxdgExporterV2,
        id: ZxdgExportedV2,
        surface: WlSurface,
    ) -> wire::Result {
        let Some(toplevel) = self.toplevel_of_surface(&surface) else {
            let error = zxdg_exporter_v2::Error::InvalidSurface;
            return Err(this.error(error, "the surface is not an xdg_toplevel"));
        };
        let handle = self.export_window(id.object(), Some(toplevel));
        id.handle(&handle);
        Ok(())
    }
}

impl zxdg_exported_v1::Requests for State {
    fn destroyed(&mut self, this: &ZxdgExportedV1) {
        self.end_exports(|export| export.object == *this.object());
    }
}

impl zxdg_exported_v2::Requests for State {
    fn destroyed(&mut self, this: &ZxdgExportedV2) {
        self.end_exports(|export| export.object == *this.object());
    }
}

impl zxdg_importer_v1::Requests for State {
    fn import(&mut self, _: &ZxdgImporterV1, id: ZxdgImportedV1, handle: &str) -> wire::Result {
        self.import_window(Imported::V1(id), handle);
        Ok(())
    }
}

impl zxdg_importer_v2::Requests for State {
    fn import_toplevel(
        &mut self,
        _: &ZxdgImporterV2,
        id: ZxdgImportedV2,
        handle: &str,
    ) -> wire::Result {
        self.import_window(Imported::V2(id), handle);
        Ok(())
    }
}

impl zxdg_imported_v1::Requests for State {
    // The first version says nothing of what is not a window; it is
    // passed over.
    fn set_parent_of(&mut self, this: &ZxdgImportedV1, surface: WlSurface) -> wire::Result {
        self.adopt(&Imported::V1(this.clone()), &surface);
        Ok(())
    }

    fn destroyed(&mut self, this: &ZxdgImportedV1) {
        self.unimport(&Imported::V1(this.clone()));
    }
}

impl zxdg_imported_v2::Requests for State {
    fn set_parent_of(&mut self, this: &ZxdgImportedV2, surface: WlSurface) -> wire::Result {
        if !self.adopt(&Imported::V2(this.clone()), &surface) {
            let error = zxdg_imported_v2::Error::InvalidSurface;
            return Err(this.error(error, "the surface is not an xdg_toplevel"));
        }
        Ok(())
    }

    fn destroyed(&mut self, this: &ZxdgImportedV2) {
        self.unimport(&Imported::V2(this.clone()));
    }
}
