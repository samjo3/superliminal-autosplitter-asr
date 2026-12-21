use alloc::string::{String, ToString};
use asr::{
    game_engine::unity::scene_manager::Scene, string::ArrayCString, Address, Address64,
    PointerSize, Process,
};

/// Wrapper around address of a GameObject
pub struct GameObject(Address);

impl GameObject {
    /// The GameObject's name
    pub fn name(&self, process: &Process) -> Option<String> {
        let name = process
            .read_pointer_path::<ArrayCString<64>>(self.0, PointerSize::Bit64, &[0x60, 0x0])
            .ok()?;
        name.validate_utf8().map(|s| s.to_string()).ok()
    }

    /// Iterator of Components attached to this GameObject
    pub fn components<'a>(
        &self,
        process: &'a Process,
    ) -> Option<impl Iterator<Item = Component> + 'a> {
        let comps_array = process
            .read_pointer(self.0 + 0x30, PointerSize::Bit64)
            .ok()?;
        let comps_len = process
            .read::<u32>(self.0 + 0x40)
            .ok()
            .filter(|i| *i < 1024)?;
        Some(Components::new(process, comps_array, comps_len))
    }

    /// Get the component with a given class name attached to this GameObject, if it exists
    pub fn get_component(&self, process: &Process, name: &str) -> Option<Component> {
        self.components(process)?
            .find(|c| c.name(process).is_some_and(|s| s == name))
    }
}

/// Wrapped around address of a Component
pub struct Component(Address);

impl Component {
    /// Address of the managed object, e.g. the C# object
    pub fn managed(&self, process: &Process) -> Option<Address> {
        process.read_pointer(self.0 + 0x28, PointerSize::Bit64).ok()
    }
    /// This component's class name
    pub fn name(&self, process: &Process) -> Option<String> {
        let obj = self.managed(process)?;
        let name = process
            .read_pointer_path::<ArrayCString<64>>(obj, PointerSize::Bit64, &[0x0, 0x0, 0x40, 0x0])
            .ok()?;
        name.validate_utf8().map(|s| s.to_string()).ok()
    }
}

pub trait SceneObjectsIterator {
    /// Iterator of all the GameObjects in the collection
    fn game_objects(&self, process: &Process) -> Option<impl Iterator<Item = GameObject>>;

    /// Get the GameObject with the given name, if it exists
    fn get_game_object(&self, process: &Process, name: &str) -> Option<GameObject> {
        self.game_objects(process)?
            .find(|go| go.name(process).is_some_and(|s| s == name))
    }
}

impl SceneObjectsIterator for Scene {
    fn game_objects(&self, process: &Process) -> Option<impl Iterator<Item = GameObject>> {
        let head = process
            .read_pointer(self.address() + 0xB0, PointerSize::Bit64)
            .ok()?;
        Some(GameObjects::new(process, head))
    }
}

struct GameObjects<'a> {
    process: &'a Process,
    head: Address,
    address: Address,
}

impl<'a> GameObjects<'a> {
    fn new(process: &'a Process, head: Address) -> Self {
        Self {
            process,
            head,
            address: head,
        }
    }
}

impl<'a> Iterator for GameObjects<'a> {
    type Item = GameObject;

    fn next(&mut self) -> Option<Self::Item> {
        let next = self
            .process
            .read_pointer(self.address, PointerSize::Bit64)
            .ok()
            .filter(|a| *a != self.head)?;
        let go = self
            .process
            .read_pointer_path::<Address64>(next, PointerSize::Bit64, &[0x10, 0x30])
            .ok()?;
        self.address = next;
        Some(GameObject(go.into()))
    }
}

struct Components<'a> {
    process: &'a Process,
    address: Address,
    count: u32,
    index: u32,
}

impl<'a> Components<'a> {
    fn new(process: &'a Process, address: Address, count: u32) -> Self {
        Self {
            process,
            address,
            count,
            index: 0,
        }
    }
}

impl<'a> Iterator for Components<'a> {
    type Item = Component;

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.count {
            return None;
        }
        let e = self
            .process
            .read_pointer(self.address + (self.index * 0x10) + 0x8, PointerSize::Bit64)
            .ok()?;
        self.index += 1;
        Some(Component(e))
    }
}
