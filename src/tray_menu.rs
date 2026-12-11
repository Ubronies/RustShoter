//! Styled Win32 menu: the OS retains navigation, dismissal, placement and accessible labels.
//! This module only returns an existing command; it does not capture, install, update or exit.
use super::{MENU,TrayCmd};
use std::cell::{Cell,RefCell};
use windows::{core::{PWSTR,w},Win32::{Foundation::{COLORREF,HWND,LPARAM,LRESULT,POINT,RECT,WPARAM},
    Graphics::{Gdi::*,Dwm::*},UI::{WindowsAndMessaging::*,Controls::*,HiDpi::GetDpiForWindow,Accessibility::{HIGHCONTRASTW,HCF_HIGHCONTRASTON}}}};
#[path="tray_icons.rs"] mod icons;
const HEADER:u32=10;const FOOTER:u32=11;const WIDTH:i32=280;
#[derive(Clone,Copy)]pub struct State {pub palette:i32,pub dark:bool,pub silent:bool,pub recording:bool,pub can_install:bool}
fn rgb(n:u32)->COLORREF{COLORREF(((n&255u32)<<16)|(n&0xff00)|((n>>16)&255u32))}
fn mix(a:u32,b:u32,n:u32)->u32{let channel=|shift:u32| -> u32 {(((a>>shift)&255u32)*(255-n)+((b>>shift)&255u32)*n)/255};channel(16)<<16|channel(8)<<8|channel(0)}
struct Paint {dpi:i32,state:State,version:String,fonts:[HFONT;3],icons:[HICON;11],brush:HBRUSH,rounded:Cell<bool>}
impl Paint {
    fn px(&self,n:i32)->i32{(n*self.dpi+48)/96}
    unsafe fn new(owner:HWND,state:State,version:&str)->Option<Self>{unsafe{
        let dpi=GetDpiForWindow(owner).max(96)as i32;
        let mut metrics=NONCLIENTMETRICSW{cbSize:std::mem::size_of::<NONCLIENTMETRICSW>()as u32,..Default::default()};
        let system_font=SystemParametersInfoW(SPI_GETNONCLIENTMETRICS,metrics.cbSize,Some((&mut metrics as *mut NONCLIENTMETRICSW).cast()),SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)).is_ok();
        let font=|size:i32,weight:i32|{if system_font{let mut f=metrics.lfMenuFont;f.lfHeight=-(size*dpi+48)/96;f.lfWidth=0;f.lfWeight=weight;CreateFontIndirectW(&f)}else{CreateFontW(-(size*dpi+48)/96,0,0,0,weight,0,0,0,DEFAULT_CHARSET,OUT_DEFAULT_PRECIS,CLIP_DEFAULT_PRECIS,CLEARTYPE_QUALITY,0,w!("Segoe UI"))}};
        let t=crate::design_tokens::tokens(state.palette,state.dark);
        let mut p=Self{dpi,state,version:version.into(),fonts:[font(13,500),font(11,400),font(16,600)],icons:[HICON::default();11],brush:CreateSolidBrush(rgb(t.bg)),rounded:Cell::new(false)};
        for(i,data)in icons::images(state.palette,state.dark).into_iter().enumerate(){
            let size=p.px(if i==0{32}else{20});
            // Windows' resource loader uses a rough downscale. Resample RGBA at the
            // exact physical pixel size first, preserving antialiased edge alpha.
            let decoded=image::load_from_memory(data).ok()?;
            let raster=decoded.resize_exact(size as u32,size as u32,image::imageops::FilterType::Lanczos3);
            let mut png=std::io::Cursor::new(Vec::new());
            raster.write_to(&mut png,image::ImageFormat::Png).ok()?;
            p.icons[i]=CreateIconFromResourceEx(png.get_ref(),true,0x30000,size,size,LR_DEFAULTCOLOR).ok()?;
        }
        if p.brush.is_invalid()||p.fonts.iter().any(|f|f.is_invalid()){return None}Some(p)
    }}
    fn rect(&self,r:RECT,l:i32,t:i32,right:i32,b:i32)->RECT{RECT{left:r.left+self.px(l),top:r.top+self.px(t),right:r.right-self.px(right),bottom:r.top+self.px(b)}}
    unsafe fn text(&self,dc:HDC,s:&str,mut r:RECT,font:usize,color:u32){unsafe{SelectObject(dc,self.fonts[font].into());SetTextColor(dc,rgb(color));DrawTextW(dc,&mut s.encode_utf16().collect::<Vec<_>>(),&mut r,DT_SINGLELINE|DT_VCENTER|DT_END_ELLIPSIS|DT_NOPREFIX);}}
    unsafe fn round(&self,dc:HDC,r:RECT,color:u32,radius:i32){unsafe{let brush=CreateSolidBrush(rgb(color));let old=SelectObject(dc,brush.into());let pen=SelectObject(dc,GetStockObject(NULL_PEN));let _=RoundRect(dc,r.left,r.top,r.right,r.bottom,self.px(radius),self.px(radius));SelectObject(dc,pen);SelectObject(dc,old);let _=DeleteObject(brush.into());}}
    fn status(&self)->&'static str{if self.state.recording{"Идёт запись"}else if self.state.silent{"Тихий режим"}else{"Готов к захвату"}}
    unsafe fn draw(&self,d:&DRAWITEMSTRUCT){unsafe{
        let dc=d.hDC;let r=d.rcItem;let s=self.state;let t=crate::design_tokens::tokens(s.palette,s.dark);
        let danger=if s.dark{0xff9b9b}else{0xb92d43};let line=mix(t.bg,t.text,30);
        let saved=SaveDC(dc);SetBkMode(dc,TRANSPARENT);FillRect(dc,&r,self.brush);
        if !self.rounded.replace(true){let hwnd=WindowFromDC(dc);if !hwnd.is_invalid(){let dark=s.dark as i32;let corner=2i32;let border=rgb(line).0;let _=DwmSetWindowAttribute(hwnd,DWMWA_USE_IMMERSIVE_DARK_MODE,(&dark as *const i32).cast(),4);let _=DwmSetWindowAttribute(hwnd,DWMWA_WINDOW_CORNER_PREFERENCE,(&corner as *const i32).cast(),4);let _=DwmSetWindowAttribute(hwnd,DWMWA_BORDER_COLOR,(&border as *const u32).cast(),4);}}
        match d.itemID{
            HEADER=>{
                let _=DrawIconEx(dc,r.left+self.px(16),r.top+self.px(14),self.icons[0],self.px(32),self.px(32),0,None,DI_NORMAL);
                self.text(dc,"RustShoter",self.rect(r,60,10,16,32),2,t.text);
                let status=if s.recording{danger}else if s.silent{t.accent}else if s.dark{0x80dfbf}else{0x08725d};
                self.text(dc,self.status(),self.rect(r,60,33,16,49),1,status);
            }
            FOOTER=>self.text(dc,&format!("RustShoter {} · локально",self.version),self.rect(r,16,0,16,22),1,t.muted),
            id if id>=100=>{let b=CreateSolidBrush(rgb(line));FillRect(dc,&self.rect(r,16,5,16,6),b);let _=DeleteObject(b.into());}
            id=>{
                if let Some((_,label,Some(command)))=MENU.iter().find(|row|row.0==id as usize){
                    let selected=(d.itemState.0&ODS_SELECTED.0)!=0;let destructive=*command==TrayCmd::Quit;
                    let fill=if selected{mix(t.bg,if destructive{danger}else{t.accent},25)}else if id==1{mix(t.bg,t.accent,18)}else{t.bg};
                    self.round(dc,self.rect(r,6,1,6,33),fill,8);
                    let icon=if id==2&&s.recording{10}else{id as usize};let _=DrawIconEx(dc,r.left+self.px(16),r.top+self.px(7),self.icons[icon],self.px(20),self.px(20),0,None,DI_NORMAL);
                    let (title,note)=label.split_once('\t').unwrap_or((label,""));
                    let title=if id==2&&s.recording{"Остановить запись"}else{title};
                    self.text(dc,title,self.rect(r,46,0,if id==4{55}else{16},34),0,if destructive{danger}else if id==1{t.accent}else{t.text});
                    if id==1{self.text(dc,note,self.rect(r,224,0,14,34),1,t.muted);}
                    if id==4&&s.silent {let chip=RECT{left:r.right-self.px(53),top:r.top+self.px(7),right:r.right-self.px(16),bottom:r.top+self.px(27)};self.round(dc,chip,mix(t.bg,t.accent,25),8);self.text(dc,"ВКЛ",RECT{left:chip.left+self.px(7),..chip},1,t.accent);}
                    if (d.itemState.0&ODS_FOCUS.0)!=0&&(d.itemState.0&ODS_NOFOCUSRECT.0)==0{let _=DrawFocusRect(dc,&self.rect(r,9,3,9,31));}
                }
            }
        }let _=RestoreDC(dc,saved);
    }}
}
impl Drop for Paint{fn drop(&mut self){unsafe{for f in self.fonts{if !f.is_invalid(){let _=DeleteObject(f.into());}}for i in self.icons{if !i.is_invalid(){let _=DestroyIcon(i);}}if !self.brush.is_invalid(){let _=DeleteObject(self.brush.into());}}}}
thread_local!{static ACTIVE:RefCell<Option<Paint>>=const{RefCell::new(None)};}
pub fn system_menu_required()->bool{let mut h=HIGHCONTRASTW{cbSize:size_of::<HIGHCONTRASTW>()as u32,..Default::default()};unsafe{SystemParametersInfoW(SPI_GETHIGHCONTRAST,h.cbSize,Some((&mut h as *mut HIGHCONTRASTW).cast()),SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)).is_err()||(h.dwFlags.0&HCF_HIGHCONTRASTON.0)!=0}}
pub unsafe fn handle(msg:u32,lp:LPARAM)->Option<LRESULT>{if lp.0==0{return None}ACTIVE.with(|a|{let a=a.borrow();let p=a.as_ref()?;unsafe{match msg{
    WM_MEASUREITEM=>{let m=&mut*(lp.0 as *mut MEASUREITEMSTRUCT);if m.CtlType!=ODT_MENU{return None}m.itemWidth=p.px(WIDTH)as u32;m.itemHeight=p.px(if m.itemID==HEADER{60}else if m.itemID==FOOTER{22}else if m.itemID>=100{8}else{34})as u32;Some(LRESULT(1))},
    WM_DRAWITEM=>{let d=&*(lp.0 as *const DRAWITEMSTRUCT);if d.CtlType!=ODT_MENU{return None}p.draw(d);Some(LRESULT(1))},_=>None}}})}
pub unsafe fn show(owner:HWND,anchor:POINT,state:State,version:&str)->Result<Option<TrayCmd>,()>{unsafe{
    if ACTIVE.with(|p|p.borrow().is_some()){return Ok(None)}
    let _=SetWindowPos(owner,None,anchor.x,anchor.y,0,0,SWP_NOSIZE|SWP_NOZORDER|SWP_NOACTIVATE);
    let paint=Paint::new(owner,state,version).ok_or(())?;let menu=CreatePopupMenu().map_err(|_|())?;
    let info=MENUINFO{cbSize:size_of::<MENUINFO>()as u32,fMask:MIM_BACKGROUND|MIM_STYLE,dwStyle:MNS_NOCHECK,hbrBack:paint.brush,..Default::default()};
    let build=(||->windows::core::Result<()>{SetMenuInfo(menu,&info)?;
        let add=|id:u32,label:&str,disabled:bool,checked:bool|->windows::core::Result<()>{let mut text:Vec<u16>=label.encode_utf16().chain(Some(0)).collect();let item=MENUITEMINFOW{cbSize:size_of::<MENUITEMINFOW>()as u32,fMask:MIIM_ID|MIIM_FTYPE|MIIM_STATE|MIIM_STRING,fType:MFT_OWNERDRAW,fState:if disabled{MFS_DISABLED}else if checked{MFS_CHECKED}else{MFS_ENABLED},wID:id,dwTypeData:PWSTR(text.as_mut_ptr()),cch:(text.len()-1)as u32,..Default::default()};InsertMenuItemW(menu,u32::MAX,true,&item)};
        add(HEADER,&format!("RustShoter {}. {}",version,paint.status()),true,false)?;
        let mut separator=100;
        for &(id,label,cmd)in MENU{if id==0{add(separator,"",true,false)?;separator+=1;continue}if cmd==Some(TrayCmd::Install)&&!state.can_install{continue}let label=if cmd==Some(TrayCmd::Video)&&state.recording{"Остановить запись\tCtrl+Shift+PrtScr"}else{label};add(id as u32,label,false,cmd==Some(TrayCmd::ToggleSilent)&&state.silent)?;}
        add(FOOTER,"RustShoter работает локально",true,false)?;Ok(())})();
    if build.is_err(){let _=DestroyMenu(menu);return Err(())}
    ACTIVE.with(|p|*p.borrow_mut()=Some(paint));let _=SetForegroundWindow(owner);
    let id=TrackPopupMenu(menu,TPM_RETURNCMD|TPM_RIGHTBUTTON|TPM_RIGHTALIGN|TPM_BOTTOMALIGN,anchor.x,anchor.y,None,owner,None).0 as usize;
    let _=DestroyMenu(menu);let _=PostMessageW(Some(owner),WM_NULL,WPARAM(0),LPARAM(0));ACTIVE.with(|p|p.borrow_mut().take());
    Ok(MENU.iter().find(|row|row.0==id&&id!=0).and_then(|row|row.2))
}}
