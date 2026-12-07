//! Document sources for reading ontology content from various locations.
//!
//! Abstracts over file paths, URLs, and compressed formats so the
//! loader can handle them uniformly.

use crate::Result;
use crate::ontology::{IRI, OntologyFormat};
use std::path::PathBuf;

/// A source from which an ontology document can be read.
pub trait OntologyDocumentSource: Send + Sync {
    /// Read the entire document content as a string.
    fn read_to_string(&mut self) -> Result<String>;

    /// Get the document IRI (the physical location).
    fn get_document_iri(&self) -> &IRI;

    /// Get the format hint, if available.
    fn get_format(&self) -> Option<OntologyFormat> {
        None
    }
}

/// An in-memory string source (for testing or pre-loaded content).
pub struct StringDocumentSource {
    content: String,
    document_iri: IRI,
    format: Option<OntologyFormat>,
}

impl StringDocumentSource {
    #[must_use]
    pub fn new(content: String, document_iri: IRI) -> Self {
        Self {
            content,
            document_iri,
            format: None,
        }
    }

    #[must_use]
    pub fn with_format(mut self, format: OntologyFormat) -> Self {
        self.format = Some(format);
        self
    }
}

impl OntologyDocumentSource for StringDocumentSource {
    fn read_to_string(&mut self) -> Result<String> {
        Ok(std::mem::take(&mut self.content))
    }

    fn get_document_iri(&self) -> &IRI {
        &self.document_iri
    }

    fn get_format(&self) -> Option<OntologyFormat> {
        self.format
    }
}

/// A local file source.
///
/// The path is supplied explicitly by the caller.  Attaching
/// [`FileDocumentSource::with_local_root`] opts the source into the F-08
/// confinement (service posture); without it the source keeps the default
/// **local-CLI trust** posture and reads whatever path it was given.
pub struct FileDocumentSource {
    path: PathBuf,
    document_iri: IRI,
    format: Option<OntologyFormat>,
    /// Confinement root (F-08): `None` = local-CLI trust, a path = the file
    /// must canonicalize under it (see [`crate::import::confine_local_path`]).
    local_root: Option<PathBuf>,
}

impl FileDocumentSource {
    /// Create a file source from a path.
    pub fn new(path: PathBuf) -> Result<Self> {
        let file_url = format!("file://{}", path.display());
        let document_iri = IRI::new(&file_url);
        let format = path
            .extension()
            .and_then(|ext| ext.to_str())
            .and_then(OntologyFormat::from_extension);
        Ok(Self {
            path,
            document_iri,
            format,
            local_root: None,
        })
    }

    /// Create a file source with an explicit format hint.
    #[must_use]
    pub fn with_format(mut self, format: OntologyFormat) -> Self {
        self.format = Some(format);
        self
    }

    /// Confine this source to `root` (F-08, service posture): `read_to_string`
    /// canonicalizes both sides (resolving `..` and symlinks) and fails with
    /// a clear error **before** opening the file when the path lands outside
    /// the root.  Omit this call for the default local-CLI trust posture.
    #[must_use]
    pub fn with_local_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.local_root = Some(root.into());
        self
    }

    /// Get the underlying path.
    #[must_use]
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// Run the F-08 confinement gate for this source's path (no-op unless a
    /// root was attached with [`Self::with_local_root`]).
    fn confine(&self) -> Result<()> {
        crate::import::confine_local_path(&self.path, self.local_root.as_deref())
            .map_err(crate::Error::import_error)
    }
}

impl OntologyDocumentSource for FileDocumentSource {
    fn read_to_string(&mut self) -> Result<String> {
        self.confine()?;
        std::fs::read_to_string(&self.path)
            .map_err(|e| crate::Error::io(format!("Failed to read {}: {e}", self.path.display())))
    }

    fn get_document_iri(&self) -> &IRI {
        &self.document_iri
    }

    fn get_format(&self) -> Option<OntologyFormat> {
        self.format
    }
}

#[cfg(feature = "http-imports")]
/// A remote HTTP(S) URL source.
pub struct UrlDocumentSource {
    url: url::Url,
    document_iri: IRI,
    format: Option<OntologyFormat>,
}

#[cfg(feature = "http-imports")]
impl UrlDocumentSource {
    /// Create a URL source.
    #[must_use]
    pub fn new(url: url::Url) -> Self {
        let document_iri = IRI::new(url.as_str());
        Self {
            url,
            document_iri,
            format: None,
        }
    }

    #[must_use]
    pub fn with_format(mut self, format: OntologyFormat) -> Self {
        self.format = Some(format);
        self
    }
}

#[cfg(feature = "http-imports")]
impl OntologyDocumentSource for UrlDocumentSource {
    fn read_to_string(&mut self) -> Result<String> {
        // The URL is supplied explicitly by the caller when constructing this
        // source, so construction is the opt-in past the default-deny
        // `allow_remote_imports` gate; every other import-policy guard still
        // applies: scheme allowlist, hostname/IP validation on every redirect
        // hop, redirect cap, connect + read timeout and the streaming
        // response byte cap (see `crate::config::ImportConfig`).
        let policy = crate::config::ImportConfig {
            allow_remote_imports: true, // explicit source = opt-in
            ..crate::config::ImportConfig::default()
        };
        let (_content_type, bytes) = crate::import::ImportManager::fetch_url_guarded(
            &self.url,
            &policy,
            std::time::Duration::from_secs(policy.import_timeout_secs),
            "*/*",
        )?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    fn get_document_iri(&self) -> &IRI {
        &self.document_iri
    }

    fn get_format(&self) -> Option<OntologyFormat> {
        self.format
    }
}

/// A gzip-compressed stdin source.
/// Uses `std::io::Read` and `flate2` to decompress gzip content from bytes.
pub struct GzipDocumentSource {
    inner: FileDocumentSource,
}

impl GzipDocumentSource {
    pub fn new(path: PathBuf) -> Result<Self> {
        Ok(Self {
            inner: FileDocumentSource::new(path)?,
        })
    }

    /// Confine the underlying file to `root` (F-08, service posture — see
    /// [`FileDocumentSource::with_local_root`]).
    #[must_use]
    pub fn with_local_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.inner = self.inner.with_local_root(root);
        self
    }
}

impl OntologyDocumentSource for GzipDocumentSource {
    fn read_to_string(&mut self) -> Result<String> {
        // F-08: run the same confinement gate as the plain file source
        // before touching the archive.
        self.inner.confine()?;
        let compressed = std::fs::read(self.inner.path())
            .map_err(|e| crate::Error::io(format!("Failed to read gzip file: {e}")))?;
        let mut decoder = flate2::read::GzDecoder::new(&compressed[..]);
        // Decompression-bomb guard: the cap is enforced while decoding, so a
        // tiny archive that expands past `MAX_DECOMPRESSED_BYTES` fails with
        // a clear error instead of buffering gigabytes.
        let bytes = crate::parsers::read_decompressed_capped(&mut decoder, "gzip decompression")?;
        String::from_utf8(bytes)
            .map_err(|e| crate::Error::io(format!("gzip output is not UTF-8: {e}")))
    }

    fn get_document_iri(&self) -> &IRI {
        self.inner.get_document_iri()
    }

    fn get_format(&self) -> Option<OntologyFormat> {
        self.inner.get_format()
    }
}

/// A gzip-compressed string source (for in-memory gzip content).
pub struct GzipStringDocumentSource {
    compressed: Vec<u8>,
    document_iri: IRI,
    format: Option<OntologyFormat>,
}

impl GzipStringDocumentSource {
    #[must_use]
    pub fn new(compressed: Vec<u8>, document_iri: IRI) -> Self {
        Self {
            compressed,
            document_iri,
            format: None,
        }
    }

    #[must_use]
    pub fn with_format(mut self, format: OntologyFormat) -> Self {
        self.format = Some(format);
        self
    }
}

impl OntologyDocumentSource for GzipStringDocumentSource {
    fn read_to_string(&mut self) -> Result<String> {
        let mut decoder = flate2::read::GzDecoder::new(&self.compressed[..]);
        // Decompression-bomb guard (see `GzipDocumentSource::read_to_string`).
        let bytes = crate::parsers::read_decompressed_capped(&mut decoder, "gzip decompression")?;
        String::from_utf8(bytes)
            .map_err(|e| crate::Error::io(format!("gzip output is not UTF-8: {e}")))
    }

    fn get_document_iri(&self) -> &IRI {
        &self.document_iri
    }

    fn get_format(&self) -> Option<OntologyFormat> {
        self.format
    }
}
