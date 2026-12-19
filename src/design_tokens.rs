// Цвета меню трея — те же, что у окон (ui/theme.slint, Windows 11). RGB, не COLORREF.
pub struct Tokens { pub bg:u32,pub text:u32,pub muted:u32,pub accent:u32 }
pub fn tokens(dark:bool)->Tokens {
    let c=if dark {[0x2b2b2b,0xffffff,0xa0a0a0,0x4cc2ff]} else {[0xf9f9f9,0x1b1b1b,0x6b6b6b,0x005fb8]};
    Tokens {bg:c[0],text:c[1],muted:c[2],accent:c[3]}
}
