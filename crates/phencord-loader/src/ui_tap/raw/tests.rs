use phencord_sigscan::StyleOffsets;

use super::{element_id, move_child, read_width_px, shared_str, take_child, ElementId, IdPath};

fn shared(tag: u8, ptr: *const u8, len: usize) -> [u64; 3] {
    [u64::from(tag), ptr as u64, len as u64]
}

#[test]
fn reads_shared_strings() {
    let mut inline = [0u8; 24];
    inline[0] = 3;
    inline[1..4].copy_from_slice(b"msg");
    let text = "channel-header";
    let stat = shared(0x18, text.as_ptr(), text.len());
    let mut arc = [0u8; 16 + 8];
    arc[16..].copy_from_slice(b"workspac");
    let arc_ss = shared(0x19, arc.as_ptr(), 8);
    // SAFETY: all three point at valid `SharedString` images that outlive the reads.
    unsafe {
        assert_eq!(shared_str(inline.as_ptr()), Some("msg"));
        assert_eq!(shared_str(stat.as_ptr().cast()), Some("channel-header"));
        assert_eq!(shared_str(arc_ss.as_ptr().cast()), Some("workspac"));
        assert_eq!(shared_str([0xffu8; 24].as_ptr()), None);
    }
}

#[test]
fn reads_element_ids() {
    let name = "msg";
    let mut named_int = [0u64; 5];
    named_int[0] = 5;
    named_int[1] = 1_300_000_000_000_000_002;
    named_int[2..5].copy_from_slice(&shared(0x18, name.as_ptr(), name.len()));
    let mut plain = [0u64; 5];
    plain[0] = 2;
    plain[1..4].copy_from_slice(&shared(0x18, "tb-pins".as_ptr(), 7));
    // SAFETY: both arrays are valid `ElementId` images.
    unsafe {
        assert_eq!(
            element_id(named_int.as_ptr().cast()),
            Some(ElementId {
                name: "msg",
                number: Some(1_300_000_000_000_000_002)
            })
        );
        assert_eq!(
            element_id(plain.as_ptr().cast()),
            Some(ElementId {
                name: "tb-pins",
                number: None
            })
        );
        assert_eq!(element_id([0xffu8; 40].as_ptr()), None);
    }
}

#[test]
fn reads_id_paths() {
    // `ArcInner<[ElementId]>`: two counts, then `msg#7` and `tb-pins`.
    let mut inner = [0u64; 2 + 2 * 5];
    inner[2] = 5;
    inner[3] = 7;
    inner[4..7].copy_from_slice(&shared(0x18, "msg".as_ptr(), 3));
    inner[7] = 2;
    inner[8..11].copy_from_slice(&shared(0x18, "tb-pins".as_ptr(), 7));
    let gid = [inner.as_ptr() as u64, 2];
    let empty = [inner.as_ptr() as u64, 0];
    // SAFETY: `gid` is a valid `Arc<[ElementId]>` image over `inner`.
    unsafe {
        let path = IdPath::read(gid.as_ptr().cast()).expect("path");
        assert_eq!(path.len(), 2);
        assert_eq!(
            path.get(0).map(|i| (i.name, i.number)),
            Some(("msg", Some(7)))
        );
        assert_eq!(path.get(1).map(|i| i.name), Some("tb-pins"));
        assert_eq!(path.without_last().len(), 1);
        assert!(IdPath::read(std::ptr::null()).is_none());
        assert!(IdPath::read(empty.as_ptr().cast()).is_none());
    }
}

struct FakeDiv {
    div: [u8; 0x90],
    children: Vec<[u8; 0x20]>,
    flag: Box<[usize; 3]>,
}

impl FakeDiv {
    fn new(markers: &[u8]) -> Self {
        let mut fake = Self {
            div: [0u8; 0x90],
            children: vec![[0u8; 0x20]; markers.len().max(4) + 4],
            flag: Box::new([markers.len() + 2, 1, 1]),
        };
        for (elem, &marker) in fake.children.iter_mut().zip(markers) {
            elem[0..8].copy_from_slice(&(fake.flag.as_mut_ptr() as usize).to_ne_bytes());
            elem[8] = marker;
        }
        let children_ptr = fake.children.as_mut_ptr() as usize;
        fake.div[0x40..0x48].copy_from_slice(&children_ptr.to_ne_bytes());
        fake.div[0x48..0x50].copy_from_slice(&markers.len().to_ne_bytes());
        fake.div[0x80..0x88].copy_from_slice(&fake.children.len().to_ne_bytes());
        fake
    }

    fn order(&self) -> Vec<u8> {
        let len = usize::from_ne_bytes(self.div[0x48..0x50].try_into().unwrap());
        self.children[..len].iter().map(|elem| elem[8]).collect()
    }
}

#[test]
fn moves_children_forward_and_backward() {
    let mut fake = FakeDiv::new(&[1, 2, 3, 4]);
    unsafe {
        assert!(move_child(fake.div.as_mut_ptr(), 0, 2));
        assert_eq!(fake.order(), [2, 3, 1, 4]);
        assert!(move_child(fake.div.as_mut_ptr(), 3, 0));
        assert_eq!(fake.order(), [4, 2, 3, 1]);
        assert!(move_child(fake.div.as_mut_ptr(), 1, 1));
        assert_eq!(fake.order(), [4, 2, 3, 1]);
    }
}

#[test]
fn refuses_to_move_children_out_of_range() {
    let mut fake = FakeDiv::new(&[1, 2]);
    unsafe {
        assert!(!move_child(fake.div.as_mut_ptr(), 0, 2));
        assert!(!move_child(fake.div.as_mut_ptr(), 2, 0));
    }
    assert_eq!(fake.order(), [1, 2]);
}

#[test]
fn takes_a_child_out_and_keeps_its_arena_reference() {
    let mut fake = FakeDiv::new(&[1, 2, 3]);
    let taken = unsafe { take_child(fake.div.as_mut_ptr(), 1) };
    assert!(taken.is_some());
    assert_eq!(fake.order(), [1, 3]);
    assert_eq!(*fake.flag, [5, 1, 1]);
}

#[test]
fn refuses_to_take_children_that_are_not_arena_elements() {
    let mut fake = FakeDiv::new(&[1, 2]);
    fake.children[0][0..8].copy_from_slice(&0usize.to_ne_bytes());
    unsafe {
        assert!(take_child(fake.div.as_mut_ptr(), 0).is_none());
        assert!(take_child(fake.div.as_mut_ptr(), 5).is_none());
    }
    assert_eq!(fake.order(), [1, 2]);
}

#[test]
fn reads_only_fixed_pixel_widths() {
    let offsets = StyleOffsets {
        size: 8,
        ..StyleOffsets::default()
    };
    let fixed = [0, u64::from(72.0f32.to_bits()) << 32];
    let relative = [0, 2 | u64::from(1.0f32.to_bits()) << 32];
    let boxed = |style: &[u64; 2]| [style.as_ptr() as u64];
    let (fixed_box, relative_box) = (boxed(&fixed), boxed(&relative));
    // SAFETY: each box holds a pointer to a style image big enough for `size`.
    unsafe {
        assert_eq!(read_width_px(fixed_box.as_ptr().cast(), 0, offsets), Some(72.0));
        assert_eq!(read_width_px(relative_box.as_ptr().cast(), 0, offsets), None);
        assert_eq!(read_width_px([0u64].as_ptr().cast(), 0, offsets), None);
    }
}
