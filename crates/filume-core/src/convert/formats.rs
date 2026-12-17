//! Formatos de saída do FiConverter e as rotas (de que tipo para qual).

use serde::{Deserialize, Serialize};

/// Família do arquivo de entrada (decide quais destinos aparecem).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Family {
    Video,
    Audio,
    Image,
    /// Imagem com vários quadros (GIF, WebP, PNG animados).
    Animation,
    Pdf,
    Subtitle,
    /// Texto, Markdown e páginas HTML.
    Text,
    Spreadsheet,
    Archive,
    /// Documentos de editor de texto (Word, OpenDocument, RTF...): pelo motor de Office.
    Document,
    /// Apresentações (PowerPoint, OpenDocument): pelo motor de Office.
    Presentation,
    /// Livros digitais (EPUB e MOBI), lidos e gravados pelo próprio núcleo.
    Ebook,
}

impl Family {
    pub fn label(self) -> &'static str {
        match self {
            Family::Video => "Vídeo",
            Family::Audio => "Áudio",
            Family::Image => "Imagem",
            Family::Animation => "Animação",
            Family::Pdf => "PDF",
            Family::Subtitle => "Legenda",
            Family::Text => "Texto",
            Family::Spreadsheet => "Planilha",
            Family::Archive => "Compactado",
            Family::Document => "Documento",
            Family::Presentation => "Apresentação",
            Family::Ebook => "Livro digital",
        }
    }
    /// Precisa do motor de Office (módulo opcional) para qualquer destino.
    pub fn needs_office(self) -> bool {
        matches!(self, Family::Document | Family::Presentation)
    }
    pub const ALL: [Family; 12] = [
        Family::Video,
        Family::Audio,
        Family::Image,
        Family::Animation,
        Family::Pdf,
        Family::Subtitle,
        Family::Text,
        Family::Spreadsheet,
        Family::Archive,
        Family::Document,
        Family::Presentation,
        Family::Ebook,
    ];
}

/// Grupo do destino na interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Group {
    Video,
    Audio,
    Image,
    Document,
    Sheet,
    Slides,
    Subtitle,
    Archive,
    Ebook,
}

impl Group {
    pub fn label(self) -> &'static str {
        match self {
            Group::Video => "Vídeo",
            Group::Audio => "Áudio",
            Group::Image => "Imagem",
            Group::Document => "Documento",
            Group::Sheet => "Planilha",
            Group::Slides => "Apresentação",
            Group::Subtitle => "Legenda",
            Group::Archive => "Compactado",
            Group::Ebook => "Livro",
        }
    }
}

/// O que acontece com a qualidade nessa rota.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Fidelity {
    /// Nada se perde (troca de contêiner, formato sem perda).
    Lossless,
    /// Recodifica com perda controlada pela qualidade escolhida.
    Lossy,
    /// O conteúdo é reconstruído (ex.: texto tirado de um PDF): a aparência muda.
    Rebuild,
}

impl Fidelity {
    pub fn label(self) -> &'static str {
        match self {
            Fidelity::Lossless => "sem perda",
            Fidelity::Lossy => "com perda",
            Fidelity::Rebuild => "reconstrução",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    /// Identificador (também a extensão, salvo `alac`).
    pub id: &'static str,
    pub ext: &'static str,
    pub name: &'static str,
    pub desc: &'static str,
    pub group: Group,
}

macro_rules! f {
    ($id:literal, $ext:literal, $name:literal, $desc:literal, $g:ident) => {
        Format { id: $id, ext: $ext, name: $name, desc: $desc, group: Group::$g }
    };
}

/// Todos os formatos de saída.
pub const OUTPUTS: &[Format] = &[
    f!("mp4", "mp4", "MP4", "Toca em qualquer aparelho e site", Video),
    f!("mkv", "mkv", "MKV", "Guarda todas as faixas de áudio e legendas", Video),
    f!("mov", "mov", "MOV", "QuickTime, para Mac e iPhone", Video),
    f!("avi", "avi", "AVI", "Formato antigo, para aparelhos de DVD e TVs antigas", Video),
    f!("gif", "gif", "GIF animado", "Animação sem som, para mensagens e sites", Image),
    f!("mp3", "mp3", "MP3", "Áudio que toca em qualquer lugar", Audio),
    f!("m4a", "m4a", "M4A (AAC)", "Melhor que o MP3 no mesmo tamanho; Apple e Android", Audio),
    f!("ogg", "ogg", "OGG (Vorbis)", "Livre, para jogos e programas", Audio),
    f!("opus", "opus", "Opus", "O menor arquivo com boa qualidade; voz e música", Audio),
    f!("flac", "flac", "FLAC", "Sem perda e compactado", Audio),
    f!("alac", "m4a", "M4A (ALAC)", "Sem perda, para iPhone e iTunes", Audio),
    f!("wav", "wav", "WAV", "Sem perda e sem compactação (arquivo grande)", Audio),
    f!("aiff", "aiff", "AIFF", "Sem perda, padrão antigo do Mac", Audio),
    f!("wma", "wma", "WMA", "Windows Media, para aparelhos antigos", Audio),
    f!("png", "png", "PNG", "Sem perda, aceita transparência", Image),
    f!("jpg", "jpg", "JPG", "Fotos em arquivo pequeno", Image),
    f!("webp", "webp", "WebP", "Sem perda, para sites", Image),
    f!("webpq", "webp", "WebP (menor)", "Fotos para sites, bem menores que em JPG", Image),
    f!("bmp", "bmp", "BMP", "Bitmap do Windows, sem compactação", Image),
    f!("tiff", "tif", "TIFF", "Sem perda, para impressão e arquivo", Image),
    f!("ico", "ico", "ICO", "Ícone do Windows (16 a 256 pixels)", Image),
    f!("tga", "tga", "TGA", "Texturas e programas gráficos antigos", Image),
    f!("qoi", "qoi", "QOI", "Sem perda, rápido de abrir", Image),
    f!("pdf", "pdf", "PDF", "Documento para enviar e imprimir", Document),
    f!("docx", "docx", "Word (DOCX)", "Abre no Word, LibreOffice e Google Docs", Document),
    f!("odt", "odt", "ODT", "Documento livre do LibreOffice", Document),
    f!("txt", "txt", "Texto", "Só o texto, sem formatação", Document),
    f!("md", "md", "Markdown", "Texto com títulos e listas marcados", Document),
    f!("html", "html", "HTML", "Página da web, abre no navegador", Document),
    f!("rtf", "rtf", "RTF", "Texto formatado, abre no Word", Document),
    f!("epub", "epub", "EPUB", "Livro para celular, Kobo, Apple Livros e envio ao Kindle", Ebook),
    f!("mobi", "mobi", "MOBI", "Livro para Kindles antigos", Ebook),
    f!("xlsx", "xlsx", "Excel (XLSX)", "Abre no Excel, LibreOffice e Google Planilhas", Sheet),
    f!("ods", "ods", "ODS", "Planilha livre do LibreOffice", Sheet),
    f!("csv", "csv", "CSV", "Tabela simples separada por ponto e vírgula; abre no Excel", Sheet),
    f!("pptx", "pptx", "PowerPoint (PPTX)", "Abre no PowerPoint, LibreOffice e Google Apresentações", Slides),
    f!("odp", "odp", "ODP", "Apresentação livre do LibreOffice", Slides),
    f!("zip", "zip", "ZIP", "Abre em qualquer computador, sem programa extra", Archive),
    f!("7z", "7z", "7z", "Fica menor; abre no 7-Zip e no WinRAR", Archive),
    f!("tgz", "tar.gz", "TAR.GZ", "Padrão do Linux e de servidores", Archive),
    f!("txz", "tar.xz", "TAR.XZ", "Fica bem menor; Linux", Archive),
    f!("srt", "srt", "SRT", "Legenda que quase todo player aceita", Subtitle),
    f!("vtt", "vtt", "WebVTT", "Legenda para sites e YouTube", Subtitle),
];

pub fn format(id: &str) -> Option<&'static Format> {
    OUTPUTS.iter().find(|f| f.id == id)
}

/// Destinos possíveis para a família, com a fidelidade esperada.
pub fn targets(family: Family) -> Vec<(&'static Format, Fidelity)> {
    use Fidelity::*;
    let ids: &[(&str, Fidelity)] = match family {
        Family::Video => &[
            ("mp4", Lossy),
            ("mkv", Lossless),
            ("mov", Lossy),
            ("avi", Lossy),
            ("gif", Lossy),
            ("mp3", Lossy),
            ("m4a", Lossy),
            ("ogg", Lossy),
            ("opus", Lossy),
            ("flac", Lossless),
            ("alac", Lossless),
            ("wav", Lossless),
            ("aiff", Lossless),
            ("wma", Lossy),
        ],
        Family::Audio => &[
            ("mp3", Lossy),
            ("m4a", Lossy),
            ("ogg", Lossy),
            ("opus", Lossy),
            ("flac", Lossless),
            ("alac", Lossless),
            ("wav", Lossless),
            ("aiff", Lossless),
            ("wma", Lossy),
        ],
        Family::Image => &[
            ("png", Lossless),
            ("jpg", Lossy),
            ("webp", Lossless),
            ("webpq", Lossy),
            ("pdf", Lossless),
            ("bmp", Lossless),
            ("tiff", Lossless),
            ("gif", Lossy),
            ("ico", Lossy),
            ("tga", Lossless),
            ("qoi", Lossless),
        ],
        Family::Animation => &[
            ("gif", Lossy),
            ("mp4", Lossy),
            ("png", Lossless),
            ("jpg", Lossy),
            ("webp", Lossless),
            ("pdf", Lossless),
        ],
        Family::Pdf => &[
            ("docx", Rebuild),
            ("png", Lossless),
            ("jpg", Lossy),
            ("txt", Rebuild),
            ("md", Rebuild),
            ("html", Rebuild),
            ("rtf", Rebuild),
        ],
        Family::Subtitle => &[("srt", Lossless), ("vtt", Lossless), ("txt", Rebuild)],
        Family::Text => &[("epub", Rebuild), ("mobi", Rebuild), ("pdf", Rebuild), ("docx", Rebuild), ("html", Rebuild), ("md", Rebuild), ("rtf", Rebuild), ("txt", Lossy)],
        Family::Spreadsheet => &[("xlsx", Rebuild), ("ods", Rebuild), ("csv", Rebuild), ("pdf", Rebuild), ("html", Rebuild), ("md", Rebuild)],
        Family::Archive => &[("zip", Lossless), ("7z", Lossless), ("tgz", Lossless), ("txz", Lossless)],
        Family::Document => &[("pdf", Lossless), ("docx", Lossless), ("odt", Lossless), ("rtf", Rebuild), ("html", Rebuild), ("md", Rebuild), ("txt", Lossy), ("epub", Rebuild), ("mobi", Rebuild)],
        Family::Presentation => &[("pdf", Lossless), ("pptx", Lossless), ("odp", Lossless), ("png", Lossless), ("jpg", Lossy)],
        Family::Ebook => &[("epub", Rebuild), ("mobi", Rebuild), ("pdf", Rebuild), ("docx", Rebuild), ("html", Rebuild), ("md", Rebuild), ("txt", Lossy)],
    };
    ids.iter().filter_map(|(id, fi)| format(id).map(|f| (f, *fi))).collect()
}

/// Extensões que nunca entram numa conversão (programas, scripts, atalhos).
pub const BLOCKED_EXTENSIONS: &[&str] = &[
    "exe", "dll", "com", "scr", "pif", "msi", "msp", "bat", "cmd", "ps1", "psm1", "vbs", "vbe", "js", "jse", "wsf", "wsh", "hta", "lnk",
    "url", "reg", "cpl", "jar", "sys", "drv", "ocx", "inf", "scf", "msc", "appx", "msix", "application", "gadget", "sh", "app",
];

/// Assinaturas de programas executáveis.
pub fn looks_executable(head: &[u8]) -> bool {
    head.starts_with(b"MZ")
        || head.starts_with(b"\x7fELF")
        || head.starts_with(&[0xCF, 0xFA, 0xED, 0xFE])
        || head.starts_with(&[0xCE, 0xFA, 0xED, 0xFE])
        || head.starts_with(&[0xCA, 0xFE, 0xBA, 0xBE])
        || head.starts_with(b"#!")
        || head.starts_with(&[0x4C, 0x00, 0x00, 0x00, 0x01, 0x14, 0x02, 0x00])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_target_exists() {
        for fam in Family::ALL {
            assert!(!targets(fam).is_empty());
        }
        assert_eq!(format("alac").unwrap().ext, "m4a");
        assert!(looks_executable(b"MZ\x90\0"));
        assert!(!looks_executable(b"%PDF-1.7"));
    }
}
