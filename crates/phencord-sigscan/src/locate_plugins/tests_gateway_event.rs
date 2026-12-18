fn elf_gateway_image(code: &[u8]) -> crate::image::BinaryImage<'_> {
    use crate::image::{Arch, BinaryFormat, BinaryImage, PointerMode, Section};

    BinaryImage {
        format: BinaryFormat::Elf,
        arch: Arch::X64,
        base_va: 0,
        slide: 0,
        text: Section {
            name: ".text".to_owned(),
            va: 0x1000,
            bytes: code,
            executable: true,
        },
        rodata: Vec::new(),
        data: Vec::new(),
        function_starts: vec![0x1000],
        pointer_mode: PointerMode::Direct,
        relocs: Vec::new(),
    }
}

fn elf_gateway_function(client_slot: u8, count_check: [u8; 3]) -> Vec<u8> {
    elf_gateway_function_with(
        client_slot,
        [
            [0x4c, 0x8b, 0xac, 0x24, 0x98, 0x01, 0x00, 0x00],
            [0x4c, 0x8b, 0xb4, 0x24, 0xa0, 0x01, 0x00, 0x00],
        ],
        [
            [0x4c, 0x89, 0xac, 0x24, 0xd0, 0x03, 0x00, 0x00],
            [0x4c, 0x89, 0xb4, 0x24, 0xd8, 0x03, 0x00, 0x00],
        ],
        count_check,
    )
}

fn elf_gateway_function_with(
    client_slot: u8,
    name_loads: [[u8; 8]; 2],
    name_stores: [[u8; 8]; 2],
    count_check: [u8; 3],
) -> Vec<u8> {
    let mut code = vec![0x48, 0x8b, 0x08];
    code.extend_from_slice(&[0x48, 0x89, 0x4c, 0x24, client_slot]);
    code.extend_from_slice(&[0xc7, 0x84, 0x24, 0xec, 0x03, 0x00, 0x00, 0x2a, 0x00, 0x00, 0x00]);
    code.extend_from_slice(&name_loads[0]);
    code.extend_from_slice(&name_loads[1]);
    code.extend_from_slice(&[0x48, 0x8d, 0xbc, 0x24, 0xb0, 0x01, 0x00, 0x00]);
    code.extend_from_slice(&[0xff, 0x15, 0x00, 0x01, 0x00, 0x00]);
    code.extend_from_slice(&[0x48, 0x89, 0x84, 0x24, 0x80, 0x08, 0x00, 0x00]);
    code.extend_from_slice(&[0x48, 0x89, 0x94, 0x24, 0x78, 0x08, 0x00, 0x00]);
    code.extend_from_slice(&name_stores[0]);
    code.extend_from_slice(&name_stores[1]);
    code.extend_from_slice(&count_check);
    code.extend_from_slice(&[0x48, 0x8b, 0x8c, 0x24, 0x80, 0x08, 0x00, 0x00]);
    code.extend_from_slice(&[0x4c, 0x8b, 0x84, 0x24, 0x78, 0x08, 0x00, 0x00]);
    code.push(0xc3);
    code
}

#[test]
fn elf_gateway_hook_is_the_payload_store_before_the_observer_loop() {
    let code = elf_gateway_function(0x18, [0x48, 0x85, 0xdb]);
    let img = elf_gateway_image(&code);
    let hook = 0x1000 + 3 + 5 + 11 + 8 + 8 + 8 + 6;

    assert_eq!(
        super::audio_voice::locate_gateway_dispatch(&img, &[0x1000]),
        Some(hook)
    );
}

#[test]
fn elf_gateway_hook_reports_the_registers_and_client_slot_it_found() {
    use super::{EventReg, GatewayEventLayout};

    let code = elf_gateway_function(0x18, [0x48, 0x85, 0xdb]);
    let img = elf_gateway_image(&code);
    let hook = super::audio_voice::locate_gateway_dispatch(&img, &[0x1000]).unwrap();
    assert_eq!(
        super::gateway_event::locate_event_layout(&img, hook),
        Some(GatewayEventLayout {
            name_ptr: EventReg::R13,
            name_len: EventReg::R14,
            observer_count: EventReg::Rbx,
            client_slot: 0x18,
        })
    );

    let code = elf_gateway_function_with(
        0x10,
        [
            [0x48, 0x8b, 0x9c, 0x24, 0xf8, 0x02, 0x00, 0x00],
            [0x4c, 0x8b, 0xac, 0x24, 0x00, 0x03, 0x00, 0x00],
        ],
        [
            [0x48, 0x89, 0x9c, 0x24, 0xa0, 0x03, 0x00, 0x00],
            [0x4c, 0x89, 0xac, 0x24, 0xa8, 0x03, 0x00, 0x00],
        ],
        [0x4d, 0x85, 0xf6],
    );
    let img = elf_gateway_image(&code);
    let hook = super::audio_voice::locate_gateway_dispatch(&img, &[0x1000]).unwrap();
    assert_eq!(
        super::gateway_event::locate_event_layout(&img, hook),
        Some(GatewayEventLayout {
            name_ptr: EventReg::Rbx,
            name_len: EventReg::R13,
            observer_count: EventReg::R14,
            client_slot: 0x10,
        })
    );
}

#[test]
fn elf_gateway_hook_rejects_layouts_it_cannot_patch_safely() {
    let wrong_client_slot = elf_gateway_function(0x48, [0x48, 0x85, 0xdb]);
    let img = elf_gateway_image(&wrong_client_slot);
    assert_eq!(super::audio_voice::locate_gateway_dispatch(&img, &[0x1000]), None);

    let no_count_check = elf_gateway_function(0x18, [0x48, 0x85, 0xc0]);
    let img = elf_gateway_image(&no_count_check);
    assert_eq!(super::audio_voice::locate_gateway_dispatch(&img, &[0x1000]), None);

    let mut branches_into_window = elf_gateway_function(0x18, [0x48, 0x85, 0xdb]);
    let second_store = 3 + 5 + 11 + 8 + 8 + 8 + 6 + 8;
    let jump_from = branches_into_window.len() - 1;
    branches_into_window.pop();
    let rel = second_store - (jump_from as i32 + 2);
    branches_into_window.extend_from_slice(&[0xeb, rel as i8 as u8, 0xc3]);
    let img = elf_gateway_image(&branches_into_window);
    assert_eq!(super::audio_voice::locate_gateway_dispatch(&img, &[0x1000]), None);
}
