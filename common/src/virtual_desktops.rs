use std::{ffi::c_void, ptr::{null, null_mut}};
use windows_sys::{core::GUID, Win32::System::Com::{
    CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
}};

const SHELL: GUID = GUID::from_u128(0xc2f03a33_21f5_47fa_b4bb_156362a2f239);
const PROVIDER: GUID = GUID::from_u128(0x6d5140c1_7436_11ce_8034_00aa006009fa);
const SERVICE: GUID = GUID::from_u128(0xc5e0cdca_7b6e_41b2_9fc4_d93975cc467b);
const MANAGER: GUID = GUID::from_u128(0xf31574d6_b682_4cdc_bd56_1827860abec6);
const DESKTOP: GUID = GUID::from_u128(0xff72ffdd_be7e_43fc_9c03_ad81681e88e4);
const NO_INTERFACE: i32 = 0x80004002u32 as i32;
const UNEXPECTED: i32 = 0x8000ffffu32 as i32;
type Ptr = *mut c_void;

#[repr(C)]
struct Unknown {
    query: usize,
    add_ref: usize,
    release: unsafe extern "system" fn(Ptr) -> u32,
}

#[repr(C)]
struct Provider {
    unknown: Unknown,
    service: unsafe extern "system" fn(Ptr, *const GUID, *const GUID, *mut Ptr) -> i32,
}

#[repr(C)]
struct Manager {
    unknown: Unknown,
    count: usize,
    move_view: usize,
    can_move: usize,
    current: unsafe extern "system" fn(Ptr, *mut Ptr) -> i32,
    list: unsafe extern "system" fn(Ptr, *mut Ptr) -> i32,
    adjacent: usize,
    switch: unsafe extern "system" fn(Ptr, Ptr) -> i32,
    create: unsafe extern "system" fn(Ptr, *mut Ptr) -> i32,
    remove: unsafe extern "system" fn(Ptr, Ptr, Ptr) -> i32,
    find: unsafe extern "system" fn(Ptr, *const GUID, *mut Ptr) -> i32,
}

#[repr(C)]
struct Desktop {
    unknown: Unknown,
    visible: usize,
    id: unsafe extern "system" fn(Ptr, *mut GUID) -> i32,
}

#[repr(C)]
struct ObjectArray {
    unknown: Unknown,
    count: unsafe extern "system" fn(Ptr, *mut u32) -> i32,
    get: unsafe extern "system" fn(Ptr, u32, *const GUID, *mut Ptr) -> i32,
}

struct Object(Ptr);

impl Object {
    unsafe fn table<T>(&self) -> &T { unsafe { &**self.0.cast::<*const T>() } }

    fn get(call: impl FnOnce(*mut Ptr) -> i32) -> Result<Self, i32> {
        let mut object = null_mut();
        check(call(&mut object))?;
        if object.is_null() { Err(UNEXPECTED) } else { Ok(Self(object)) }
    }

    fn id(&self) -> Result<u128, i32> {
        let mut id = GUID::from_u128(0);
        unsafe { check((self.table::<Desktop>().id)(self.0, &mut id))?; }
        Ok((u128::from(id.data1) << 96) | (u128::from(id.data2) << 80)
            | (u128::from(id.data3) << 64) | u128::from(u64::from_be_bytes(id.data4)))
    }
}

impl Drop for Object {
    fn drop(&mut self) { unsafe { (self.table::<Unknown>().release)(self.0); } }
}

fn check(hr: i32) -> Result<(), i32> { if hr < 0 { Err(hr) } else { Ok(()) } }

struct Apartment(bool);
impl Drop for Apartment {
    fn drop(&mut self) { if self.0 { unsafe { CoUninitialize(); } } }
}

pub struct Desktops {
    object: Object,
    _apartment: Apartment,
}

impl Desktops {
    pub fn open() -> Result<Self, i32> {
        if crate::glass::build() != 15035 { return Err(NO_INTERFACE); }
        unsafe {
            let hr = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
            if hr < 0 && hr != 0x80010106u32 as i32 { return Err(hr); }
            let apartment = Apartment(hr >= 0);
            let shell = Object::get(|out| CoCreateInstance(&SHELL, null_mut(), CLSCTX_LOCAL_SERVER, &PROVIDER, out))?;
            let object = Object::get(|out| (shell.table::<Provider>().service)(shell.0, &SERVICE, &MANAGER, out))?;
            Ok(Self { object, _apartment: apartment })
        }
    }

    fn manager(&self) -> &Manager { unsafe { self.object.table() } }

    fn find(&self, id: u128) -> Result<Object, i32> {
        unsafe { Object::get(|out| (self.manager().find)(self.object.0, &GUID::from_u128(id), out)) }
    }

    pub fn current(&self) -> Result<u128, i32> {
        unsafe { Object::get(|out| (self.manager().current)(self.object.0, out))?.id() }
    }

    pub fn ids(&self) -> Result<Vec<u128>, i32> {
        unsafe {
            let array = Object::get(|out| (self.manager().list)(self.object.0, out))?;
            let table = array.table::<ObjectArray>();
            let mut count = 0;
            check((table.count)(array.0, &mut count))?;
            (0..count).map(|index| Object::get(|out| (table.get)(array.0, index, &DESKTOP, out))?.id()).collect()
        }
    }

    pub fn switch(&self, id: u128) -> Result<(), i32> {
        let desktop = self.find(id)?;
        unsafe { check((self.manager().switch)(self.object.0, desktop.0)) }
    }

    pub fn create(&self) -> Result<u128, i32> {
        unsafe { Object::get(|out| (self.manager().create)(self.object.0, out))?.id() }
    }

    pub fn remove(&self, id: u128, fallback: u128) -> Result<(), i32> {
        let desktop = self.find(id)?;
        let fallback = self.find(fallback)?;
        unsafe { check((self.manager().remove)(self.object.0, desktop.0, fallback.0)) }
    }
}
