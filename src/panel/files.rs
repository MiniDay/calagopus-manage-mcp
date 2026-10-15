//! File-manager endpoints: listing, stat, directory creation and download/upload URLs.

use reqwest::{Method, Response};

use crate::error::Result;
use crate::model::{
    CreateDirectoryPayload, DirectoryEntry, DirectoryListing, DownloadUrl, StatEnvelope,
    StatPayload, UploadUrl,
};

use super::upload::with_upload_params;
use super::{PanelClient, map_status, transport_error};

impl PanelClient {
    /// List one directory page.
    pub async fn list_directory(
        &self,
        server: &str,
        directory: &str,
        page: i64,
        per_page: i64,
    ) -> Result<DirectoryListing> {
        let response = self
            .request(Method::GET, &format!("/servers/{server}/files/list"))
            .query(&[
                ("directory", directory.to_string()),
                ("page", page.to_string()),
                ("per_page", per_page.to_string()),
            ])
            .send()
            .await
            .map_err(|e| transport_error(&self.base, e))?;
        self.decode(response, Some("files.read")).await
    }

    /// Stat entries inside `root`.
    pub async fn stat(
        &self,
        server: &str,
        root: &str,
        names: &[String],
    ) -> Result<Vec<DirectoryEntry>> {
        let response = self
            .request(Method::POST, &format!("/servers/{server}/files/stat"))
            .json(&StatPayload { root, files: names })
            .send()
            .await
            .map_err(|e| transport_error(&self.base, e))?;
        let envelope: StatEnvelope = self.decode(response, Some("files.read")).await?;
        Ok(envelope.entries)
    }

    /// Create a directory inside `root`.
    pub async fn create_directory(&self, server: &str, root: &str, name: &str) -> Result<()> {
        let response = self
            .request(
                Method::POST,
                &format!("/servers/{server}/files/create-directory"),
            )
            .json(&CreateDirectoryPayload { root, name })
            .send()
            .await
            .map_err(|e| transport_error(&self.base, e))?;
        self.accept_empty(response, Some("files.create")).await
    }

    /// Ask for a signed, single-use download URL on the node daemon.
    pub async fn download_url(
        &self,
        server: &str,
        root: &str,
        file: &str,
        directory: bool,
    ) -> Result<String> {
        let response = self
            .request(Method::GET, &format!("/servers/{server}/files/download"))
            .query(&[
                ("root", root.to_string()),
                ("files", file.to_string()),
                ("directory", directory.to_string()),
            ])
            .send()
            .await
            .map_err(|e| transport_error(&self.base, e))?;
        let envelope: DownloadUrl = self.decode(response, Some("files.read-content")).await?;
        Ok(envelope.url)
    }

    /// Ask for a signed resumable-upload URL bound to a destination directory and file.
    pub async fn upload_url(&self, server: &str, directory: &str, file: &str) -> Result<String> {
        let response = self
            .request(Method::GET, &format!("/servers/{server}/files/upload"))
            .send()
            .await
            .map_err(|e| transport_error(&self.base, e))?;
        let envelope: UploadUrl = self.decode(response, Some("files.create")).await?;
        Ok(with_upload_params(&envelope.url, directory, file))
    }

    /// Open a stream over `files/contents` (raw bytes, no archive wrapping).
    pub async fn contents(&self, server: &str, file: &str) -> Result<Response> {
        let response = self
            .request(Method::GET, &format!("/servers/{server}/files/contents"))
            .query(&[("file", file.to_string())])
            .send()
            .await
            .map_err(|e| transport_error(&self.base, e))?;
        map_status(self.base.clone(), response, Some("files.read-content")).await
    }

    /// Fetch a signed node URL. No panel credentials are attached — the URL carries its
    /// own short-lived token, and the daemon lives on a different host.
    pub async fn fetch_url(&self, url: &str) -> Result<Response> {
        let response = self
            .stream_http
            .get(url)
            .send()
            .await
            .map_err(|e| transport_error(url, e))?;
        map_status(url.to_string(), response, None).await
    }
}
