//! Monochrome icons described on a 24x24 grid and rasterized at any size.
//!
//! Each icon is a `|`-separated list of drawing operations. The first argument is the
//! shade in percent (0 erases):
//!   p shade path | s shade width path | r shade x y w h | o shade cx cy r
//!   c shade width cx cy r | g shade cx cy outer inner teeth
use tiny_skia::{BlendMode, Color, FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Stroke, Transform};

macro_rules! icons {
    ($($name:ident $text:literal $ops:expr;)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Icon { $($name),* }
        impl Icon {
            #[allow(dead_code)]
            pub const ALL: &[Icon] = &[$(Icon::$name),*];
            /// Two-column stand-in for terminals that cannot show pixels.
            pub fn text(self) -> &'static str { match self { $(Icon::$name => $text),* } }
            fn ops(self) -> &'static str { match self { $(Icon::$name => $ops),* } }
            /// Looks an icon up by its name in extension manifests, e.g. `text-file`.
            pub fn by_name(name: &str) -> Option<Icon> {
                let plain = name.replace(['-', '_'], "").to_lowercase();
                $(if stringify!($name).to_lowercase() == plain { return Some(Icon::$name); })*
                None
            }
        }
    };
}

macro_rules! folder {
    ($($extra:literal)?) => {
        concat!(
            "p 55 M2 6 L2 4.5 L3 3.5 L9 3.5 L11 6 L21 6 L22 7 L22 20 L2 20 Z",
            "|p 100 M2 9 L22 9 L22 20 L21 20.7 L3 20.7 L2 20 Z",
            $("|", $extra)?
        )
    };
}

icons! {
    Folder "■ " folder!();
    FolderMusic "■ " folder!("s 0 1.6 M11 18 L11 12 L15.5 11 L15.5 17|o 0 9.8 18 1.7|o 0 14.3 17 1.7");
    FolderPicture "■ " folder!("p 0 M6 18.5 L11 12 L14 15.5 L15.5 14 L18 18.5 Z");
    FolderVideo "■ " folder!("p 0 M9.5 11.5 L16 15 L9.5 18.5 Z");
    FolderDownload "■ " folder!("s 0 1.8 M12 10.8 L12 17.5 M8.8 14.6 L12 17.8 L15.2 14.6");
    FolderPublic "■ " folder!("o 0 12 12.8 1.8|p 0 M8.5 18.8 L8.5 17 L10 15.4 L14 15.4 L15.5 17 L15.5 18.8 Z");
    FolderTemplate "■ " folder!("s 0 1.4 M8.5 18.5 L12 11.5 L15.5 18.5 Z");
    FolderDocument "■ " folder!("s 0 1.3 M8 12.6 L16 12.6 M8 15 L16 15 M8 17.4 L13 17.4");
    Desktop "▣ " "r 100 2 3 20 14|r 0 3.4 4.4 17.2 11.2|r 60 4.4 5.4 15.2 9.2|r 100 10 17 4 2.4|r 100 6.5 19.2 11 1.8";
    Home "⌂ " "p 100 M12 2 L23 12 L21.3 13.6 L12 5.2 L2.7 13.6 L1 12 Z|p 80 M4.6 13.6 L12 7 L19.4 13.6 L19.4 21.5 L4.6 21.5 Z|r 0 9.8 14.8 4.4 6.7|r 100 16.8 3 2.8 5";
    Terminal ">_" "r 100 1.5 3.5 21 17|r 0 3 5 18 14|s 100 2 M5.5 8.5 L9.5 12 L5.5 15.5|r 100 11.5 14.6 6 1.9";
    Prompt ">_" "s 100 2.6 M3 6.5 L9.5 12 L3 17.5|r 100 12 16.4 9 2.4";
    Globe "◎ " "c 100 1.6 12 12 9.6|s 100 1.3 M2.8 12 L21.2 12 M4 7 L20 7 M4 17 L20 17 M12 2.4 L12 21.6|s 100 1.4 M12 2.4 C6 7 6 17 12 21.6 M12 2.4 C18 7 18 17 12 21.6";
    Browser "◎ " "r 100 2 3.5 20 17|r 0 3.4 8 17.2 11|r 0 4 5 1.6 1.6|r 0 6.6 5 1.6 1.6|r 0 9.6 5 10.6 1.6|r 60 5 9.6 14 7.8";
    Gear "* " "g 100 12 12 10.8 7.8 8|o 0 12 12 3.7";
    Trash "▽ " "r 100 9 1.8 6 1.8|r 100 3.5 4 17 2.2|p 85 M5 7.6 L19 7.6 L17.8 22 L6.2 22 Z|s 0 1.5 M9.3 10 L9.8 19.5 M12 10 L12 19.5 M14.7 10 L14.2 19.5";
    TrashFull "▼ " "r 100 9 1.8 6 1.8|r 100 3.5 4 17 2.2|p 100 M5 7.6 L19 7.6 L17.8 22 L6.2 22 Z|s 0 1.4 M9 16.5 L12 11 L15 16.5 Z";
    TextFile "≡ " "p 100 M4 1.5 L15 1.5 L20.5 7 L20.5 22.5 L4 22.5 Z|p 0 M15 1.5 L15 7 L20.5 7 L20.5 1 Z|p 60 M15.8 2.6 L15.8 6.2 L19.6 6.2 Z|s 0 1.3 M7 10 L17.5 10 M7 13 L17.5 13 M7 16 L17.5 16 M7 19 L14 19 M7 7 L12.5 7";
    File "□ " "p 85 M4 1.5 L15 1.5 L20.5 7 L20.5 22.5 L4 22.5 Z|p 0 M15 1.5 L15 7 L20.5 7 L20.5 1 Z|p 60 M15.8 2.6 L15.8 6.2 L19.6 6.2 Z";
    CodeFile "{}" "p 85 M4 1.5 L15 1.5 L20.5 7 L20.5 22.5 L4 22.5 Z|p 0 M15 1.5 L15 7 L20.5 7 L20.5 1 Z|p 60 M15.8 2.6 L15.8 6.2 L19.6 6.2 Z|s 0 1.7 M10 11 L7 14.5 L10 18 M14.5 11 L17.5 14.5 L14.5 18";
    ImageFile "▒ " "r 100 2 4 20 16|r 0 3.5 5.5 17 13|o 100 8 9.6 1.9|p 80 M4.2 18 L10 11.8 L13 15 L15.6 12.4 L19.8 18 Z";
    AudioFile "♪ " "s 100 2 M9 18 L9 4.5 L19 2.8 L19 16|p 100 M8.2 3.6 L20 1.8 L20 6 L8.2 7.8 Z|o 100 6.4 18.2 3.4|o 100 16.4 16.2 3.4";
    VideoFile "► " "r 100 2 4 20 16|r 0 5.6 5.6 12.8 12.8|p 100 M9.5 8 L16 12 L9.5 16 Z|r 0 3 6 1.5 2|r 0 3 11 1.5 2|r 0 3 16 1.5 2|r 0 19.5 6 1.5 2|r 0 19.5 11 1.5 2|r 0 19.5 16 1.5 2";
    Archive "▤ " "r 100 2 3 20 5|r 80 3 9 18 12.5|r 0 9 11 6 2.2";
    Program "◆ " "r 100 2 3 20 18|r 0 3.5 7.5 17 12|r 75 5.5 9.5 6 8|r 45 13 9.5 5.5 3.4|r 45 13 14.1 5.5 3.4";
    Search "? " "c 100 2.4 10 10 6.8|s 100 3 M15.2 15.2 L21.5 21.5";
    Run "> " "o 100 12 12 10.5|p 0 M9 6.5 L17.5 12 L9 17.5 Z";
    Power "o " "s 100 2.6 M7.2 5.6 C0.4 10.5 3.6 21 12 21 C20.4 21 23.6 10.5 16.8 5.6|s 100 2.8 M12 2 L12 11.5";
    Restart "@ " "s 100 2.5 M19.6 8.6 C16 1.8 4.4 2.6 3.6 12 C3.6 21.4 16.4 23.4 20 15|p 100 M21.8 2.6 L21.8 10.4 L14.2 9.4 Z";
    Moon "( " "p 100 M15 2 C5 2 1.5 11 6 17.4 C10 22.8 18 22.6 21.6 16.6 C13.4 18.6 8.6 9.4 15 2 Z";
    Exit "< " "r 100 2 2.5 11 19|r 0 3.6 4.1 7.8 15.8|s 100 2.4 M8.5 12 L20 12 M16 7.5 L20.8 12 L16 16.5";
    Monitor "~ " "r 100 1.5 3.5 21 15|r 0 3 5 18 12|s 100 1.6 M4 11.5 L8 11.5 L10 7.5 L13 15 L15 11.5 L20 11.5|r 100 7 19.5 10 1.8";
    Cpu "# " "r 100 5 5 14 14|r 0 7 7 10 10|r 75 8.8 8.8 6.4 6.4|s 100 1.5 M8.5 1.5 L8.5 5 M12 1.5 L12 5 M15.5 1.5 L15.5 5 M8.5 19 L8.5 22.5 M12 19 L12 22.5 M15.5 19 L15.5 22.5 M1.5 8.5 L5 8.5 M1.5 12 L5 12 M1.5 15.5 L5 15.5 M19 8.5 L22.5 8.5 M19 12 L22.5 12 M19 15.5 L22.5 15.5";
    Disk "▬ " "p 60 M5 4 L19 4 L22 14 L2 14 Z|r 100 2 14 20 6.5|r 0 4.5 16.4 9 1.6|o 0 18.8 17.2 1.4";
    Usb "¥ " "r 100 6 8.5 12 13.5|r 100 8 2 8 6|r 0 9.6 3.6 1.7 2.6|r 0 12.7 3.6 1.7 2.6|r 0 8.5 18 7 1.6";
    Edit "/ " "p 100 M16.6 1.8 L22 7.2 L8 21.2 L2 22 L2.8 16 Z|s 0 1.2 M14 4.6 L19.2 9.8|p 0 M4.2 17.6 L6.4 19.8 L3.6 20.4 Z";
    Music "♫ " "s 100 2 M9 18 L9 4.5 L19 2.8 L19 16|p 100 M8.2 3.6 L20 1.8 L20 6 L8.2 7.8 Z|o 100 6.4 18.2 3.4|o 100 16.4 16.2 3.4";
    Picture "▒ " "r 100 2 4 20 16|r 0 3.5 5.5 17 13|o 100 8 9.6 1.9|p 80 M4.2 18 L10 11.8 L13 15 L15.6 12.4 L19.8 18 Z";
    Package "▤ " "p 60 M12 1.5 L22 6.5 L12 11.5 L2 6.5 Z|p 100 M2 7.8 L11.3 12.6 L11.3 22.6 L2 17.6 Z|p 80 M22 7.8 L12.7 12.6 L12.7 22.6 L22 17.6 Z";
    Game "+ " "p 100 M6 6.5 L18 6.5 C22 6.5 23.4 13 23 17 C22.6 20.4 19 20 17 16.4 L7 16.4 C5 20 1.4 20.4 1 17 C0.6 13 2 6.5 6 6.5 Z|s 0 1.8 M7.6 8.6 L7.6 14 M4.9 11.3 L10.3 11.3|o 0 15.4 12.6 1.3|o 0 18.4 10 1.3";
    Calculator "= " "r 100 4 1.5 16 21|r 0 6 3.8 12 4.4|r 0 6 10.4 3 2.6|r 0 10.5 10.4 3 2.6|r 0 15 10.4 3 2.6|r 0 6 14.4 3 2.6|r 0 10.5 14.4 3 2.6|r 0 15 14.4 3 2.6|r 0 6 18.2 7.5 2.4|r 0 15 18.2 3 2.4";
    Tools "% " "s 100 3 M4.5 19.5 L14 10|p 100 M12.4 7.4 C11.6 3.2 15.6 0.8 19 2.2 L15.6 5.6 L18.4 8.4 L21.8 5 C23.2 8.4 20.8 12.4 16.6 11.6 Z|s 70 2.8 M4 4.5 L20 20.5";
    Assistant "¤ " "r 100 3 7 18 13|r 0 5 9 14 9|r 100 7.4 11.4 2.8 3|r 100 13.8 11.4 2.8 3|r 100 11.1 2.6 1.8 4.4|o 100 12 2.6 1.7|r 100 0.8 11 1.6 5|r 100 21.6 11 1.6 5|r 80 9 15.6 6 1.2";
    Font "A " "r 100 1.5 1.5 21 21|p 0 M10 4.5 L14 4.5 L19 19.5 L15.8 19.5 L14.8 16.2 L9.2 16.2 L8.2 19.5 L5 19.5 Z|p 100 M12 7.8 L13.9 13.4 L10.1 13.4 Z";
    Palette "% " "r 100 1.5 3.5 21 17|r 0 3 5 18 14|r 100 4.5 6.5 4.4 5|r 65 9.8 6.5 4.4 5|r 35 15.1 6.5 4.4 5|r 45 4.5 12.5 4.4 5|r 100 9.8 12.5 4.4 5|r 65 15.1 12.5 4.4 5";
    Panel "_ " "r 100 1.5 3.5 21 17|r 0 3 5 18 14|r 100 4 14 7 3.6|r 60 12.5 14 7.5 3.6";
    Keyboard ": " "r 100 1 5.5 22 13.5|r 0 3 7.6 2.2 2.2|r 0 6.6 7.6 2.2 2.2|r 0 10.2 7.6 2.2 2.2|r 0 13.8 7.6 2.2 2.2|r 0 17.4 7.6 3.4 2.2|r 0 3 11.2 3.4 2.2|r 0 7.8 11.2 2.2 2.2|r 0 11.4 11.2 2.2 2.2|r 0 15 11.2 5.8 2.2|r 0 6.5 14.9 11 2";
    Mouse "o " "p 100 M12 1.5 C6 1.5 5 5 5 9 L5 15.5 C5 20 8 22.5 12 22.5 C16 22.5 19 20 19 15.5 L19 9 C19 5 18 1.5 12 1.5 Z|s 0 1.4 M5 10.4 L19 10.4 M12 1.5 L12 10.4|r 100 11 4.2 2 4";
    Speaker "♪ " "p 100 M1.5 8.6 L6 8.6 L12 3 L12 21 L6 15.4 L1.5 15.4 Z|s 100 1.8 M15 8.4 C17 10.4 17 13.6 15 15.6 M18 5.4 C22 9 22 15 18 18.6";
    SpeakerMute "x " "p 100 M1.5 8.6 L6 8.6 L12 3 L12 21 L6 15.4 L1.5 15.4 Z|s 100 2.2 M15 8.8 L21.8 15.4 M21.8 8.8 L15 15.4";
    Wifi "≈ " "s 100 2 M1.4 8.8 C7.4 2.8 16.6 2.8 22.6 8.8 M5 12.8 C9 8.8 15 8.8 19 12.8 M8.6 16.6 C10.8 14.6 13.2 14.6 15.4 16.6|o 100 12 20.2 1.9";
    Wired "¬ " "r 100 8 2 8 6.5|r 100 1.5 15 8 6.5|r 100 14.5 15 8 6.5|s 100 1.8 M12 8.5 L12 11.8 M5.5 15 L5.5 11.8 L18.5 11.8 L18.5 15";
    Offline "! " "s 35 2 M1.4 8.8 C7.4 2.8 16.6 2.8 22.6 8.8 M5 12.8 C9 8.8 15 8.8 19 12.8|s 100 2.4 M8.4 14.4 L15.6 21.6 M15.6 14.4 L8.4 21.6";
    Bluetooth "B " "s 100 1.9 M6 7.2 L17.4 16.8 L12 21.8 L12 2.2 L17.4 7.2 L6 16.8";
    Battery "▪ " "r 100 1.5 6.5 18.5 11|r 0 3.2 8.2 15.1 7.6|r 100 20.6 9.6 2 4.8|r 85 4.4 9.4 9.5 5.2";
    Info "i " "o 100 12 12 10.5|r 0 10.7 10.2 2.6 8|o 0 12 6.6 1.7";
    Warning "! " "p 100 M12 1.8 L23.2 21.6 L0.8 21.6 Z|r 0 10.8 8.6 2.4 7|r 0 10.8 17 2.4 2.4";
    ArrowLeft "< " "s 100 2 M21.5 12 L3.5 12 M10.5 5 L3.2 12 L10.5 19";
    ArrowRight "> " "s 100 2 M2.5 12 L20.5 12 M13.5 5 L20.8 12 L13.5 19";
    ArrowUp "^ " "s 100 2 M12 21.5 L12 3.5 M5 10.5 L12 3.2 L19 10.5";
    WinMin "_ " "r 100 5 16.5 14 2.2";
    WinMax "□ " "s 100 2 M5 5 L19 5 L19 19 L5 19 Z|r 100 10 10 4 4";
    WinClose "x " "s 100 2.2 M5 5 L19 19 M19 5 L5 19";
    ViewList "≣ " "r 100 3 4 3.5 3.5|r 100 9 4.5 12 2.5|r 100 3 10.5 3.5 3.5|r 100 9 11 12 2.5|r 100 3 17 3.5 3.5|r 100 9 17.5 12 2.5";
    ViewTiles "▦ " "r 100 3 3 8 8|r 100 13 3 8 8|r 100 3 13 8 8|r 100 13 13 8 8";
    WinBack "▫ " "s 100 2 M4 4 L15 4 L15 9 M4 4 L4 15 L9 15|r 100 9 9 11 11";
    Lock "¤ " "r 100 4 10 16 12|s 100 2.4 M7.5 10 L7.5 7 C7.5 1.6 16.5 1.6 16.5 7 L16.5 10|r 0 11 13.5 2 5";
    Clipboard "▤ " "r 100 4 4 16 18|r 0 6.2 6.2 11.6 13.6|r 100 8.5 2 7 4.5|r 100 8 10 8 1.8|r 100 8 13.5 8 1.8|r 100 8 17 5 1.8";
    Bell "♪ " "r 100 10.5 2 3 3|r 100 7 5 10 11|r 100 4 16 16 2.5|r 100 9.5 20 5 2.5";
    CheckOn "■ " "r 100 2.5 2.5 19 19|s 0 2.6 M6.4 12.4 L10.4 16.6 L17.8 7.4";
    CheckOff "□ " "s 100 1.7 M3.4 3.4 L20.6 3.4 L20.6 20.6 L3.4 20.6 Z";
    DropDown "▼ " "p 100 M4 7.5 L20 7.5 L12 17.5 Z";
}

fn parse_path(s: &str) -> Option<Path> {
    let mut pb = PathBuilder::new();
    let mut cmd = ' ';
    let mut n: Vec<f32> = Vec::new();
    for tok in s.split_whitespace() {
        let tok = match tok.strip_prefix(|c: char| c.is_ascii_uppercase()) {
            Some(rest) => {
                cmd = tok.chars().next()?;
                n.clear();
                rest
            }
            None => tok,
        };
        if cmd == 'Z' {
            pb.close();
            continue;
        }
        n.push(tok.parse().ok()?);
        match (cmd, n.len()) {
            ('M', 2) => pb.move_to(n[0], n[1]),
            ('L', 2) => pb.line_to(n[0], n[1]),
            ('C', 6) => pb.cubic_to(n[0], n[1], n[2], n[3], n[4], n[5]),
            _ => continue,
        }
        n.clear();
    }
    pb.finish()
}

fn gear(cx: f32, cy: f32, outer: f32, inner: f32, teeth: usize) -> Option<Path> {
    let mut pb = PathBuilder::new();
    let step = std::f32::consts::TAU / teeth as f32;
    for i in 0..teeth {
        for (k, (off, r)) in [(-0.30, inner), (-0.19, outer), (0.19, outer), (0.30, inner)].into_iter().enumerate() {
            let a = (i as f32 + off) * step;
            let (x, y) = (cx + a.sin() * r, cy - a.cos() * r);
            if i == 0 && k == 0 { pb.move_to(x, y) } else { pb.line_to(x, y) }
        }
    }
    pb.close();
    pb.finish()
}

/// Renders the icon centred in a `w`x`h` coverage mask.
pub fn rasterize(icon: Icon, w: usize, h: usize) -> Vec<u8> {
    let Some(mut pm) = Pixmap::new(w as u32, h as u32) else { return vec![0; w * h] };
    let side = w.min(h) as f32 * if h > w.min(h) || w > 48 { 0.86 } else { 0.94 };
    let k = side / 24.0;
    let tf = Transform::from_scale(k, k).post_translate((w as f32 - side) / 2.0, (h as f32 - side) / 2.0);
    for op in icon.ops().split('|') {
        let mut it = op.splitn(3, ' ');
        let (Some(kind), Some(shade), Some(rest)) = (it.next(), it.next(), it.next()) else { continue };
        let alpha = shade.parse::<f32>().unwrap_or(100.0) / 100.0;
        let mut paint = Paint { blend_mode: BlendMode::Source, ..Paint::default() };
        paint.set_color(Color::from_rgba(1.0, 1.0, 1.0, alpha).unwrap_or(Color::WHITE));
        // Pixel-aligned rectangles stay crisp at small sizes.
        paint.anti_alias = kind != "r";
        let n: Vec<f32> = rest.split(' ').map_while(|v| v.parse().ok()).collect();
        let (path, stroke) = match (kind, n.as_slice()) {
            ("p", _) => (parse_path(rest), None),
            ("s", &[width, ..]) => (rest.split_once(' ').and_then(|(_, p)| parse_path(p)), Some(width)),
            ("r", &[x, y, rw, rh]) => {
                (tiny_skia::Rect::from_xywh(x, y, rw, rh).map(PathBuilder::from_rect), None)
            }
            ("o", &[x, y, r]) => (PathBuilder::from_circle(x, y, r), None),
            ("c", &[width, x, y, r]) => (PathBuilder::from_circle(x, y, r), Some(width)),
            ("g", &[x, y, a, b, t]) => (gear(x, y, a, b, t as usize), None),
            _ => (None, None),
        };
        let Some(path) = path else { continue };
        match stroke {
            Some(width) => {
                let stroke = Stroke {
                    width,
                    line_cap: LineCap::Butt,
                    line_join: LineJoin::Miter,
                    ..Stroke::default()
                };
                pm.stroke_path(&path, &paint, &stroke, tf, None);
            }
            None => pm.fill_path(&path, &paint, FillRule::Winding, tf, None),
        }
    }
    pm.pixels().iter().map(|p| p.alpha()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_operation_parses_and_draws() {
        for &icon in Icon::ALL {
            for op in icon.ops().split('|') {
                let (kind, rest) = op.split_once(' ').unwrap();
                let body = rest.split_once(' ').unwrap().1;
                match kind {
                    "p" => assert!(parse_path(body).is_some(), "{icon:?}: {op}"),
                    "s" => assert!(parse_path(body.split_once(' ').unwrap().1).is_some(), "{icon:?}: {op}"),
                    "r" | "o" | "c" | "g" => {}
                    _ => panic!("{icon:?}: unknown op {op}"),
                }
            }
            assert!(rasterize(icon, 20, 20).iter().any(|&a| a > 100), "{icon:?} is blank");
        }
    }
}
