// Generated from ui/palettes.json. Colours are RGB (not COLORREF).
#[allow(dead_code)] // hover и lead — на будущее для меню трея
pub struct Tokens { pub bg:u32,pub text:u32,pub muted:u32,pub accent:u32,pub hover:u32,pub lead:u32 }
pub fn tokens(index:i32,dark:bool)->Tokens {
    let colors=match (index,dark) {
        (0,true)=>[0x1c2a3e,0xedf3fd,0xc7d2e3,0xffc87b,0x111d2e,0x142136],
        (0,false)=>[0xffffff,0x24334c,0x536178,0x9c4a0b,0xf6f7fb,0xedf1f8],
        (1,true)=>[0x2a344b,0xeff6ff,0xc9d6e5,0x89e3ef,0x20283d,0x1b2539],
        (1,false)=>[0xffffff,0x29384e,0x53647b,0x166f82,0xedf2f8,0xe9eff6],
        (2,true)=>[0x302841,0xf4efff,0xd3c7e4,0xd7baff,0x221d34,0x211a32],
        (2,false)=>[0xffffff,0x342d46,0x655a75,0x7549aa,0xf4effa,0xeee8f5],
        (3,true)=>[0x243b35,0xeefaf4,0xc2dace,0xa4e4bc,0x182e29,0x19302a],
        (3,false)=>[0xffffff,0x253c32,0x506a5c,0x1c684b,0xedf4ed,0xe8f1e9],
        _=>return tokens(1,dark),
    };
    Tokens {bg:colors[0],text:colors[1],muted:colors[2],accent:colors[3],hover:colors[4],lead:colors[5]}
}
