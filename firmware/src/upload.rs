//! firmware/src/upload.rs
//! post_image(stack, url, &[u8])
//! HTTP POST of a byte slice (reqwless, plain HTTP)

use embassy_net::dns::DnsSocket;
use embassy_net::tcp::client::{TcpClient, TcpClientState};
use embassy_net::Stack;
use reqwless::client::HttpClient;
use reqwless::headers::ContentType;
use reqwless::request::{Method, RequestBuilder};


#[derive(Debug, defmt::Format)]
pub enum Error {
    Request(reqwless::Error),
    Send(reqwless::Error),
}

//.Post 'body' as application/octet-stream to 'url', return the HTTP status code
pub async fn post_bytes(stack: Stack<'_>, url: &str, body: &[u8]) -> Result<u16, Error> {
    let mut rx_buffer = [0_u8; 512];
    let client_state = TcpClientState::<1, 4096, 1024>::new();
    let tcp_client = TcpClient::new(stack, &client_state);
    let dns_client = DnsSocket::new(stack);
    let mut http_client = HttpClient::new(&tcp_client, &dns_client);

    let request = http_client.request(Method::POST, url).await.map_err(Error::Request)?;
    let mut request = request
        .body(body)
        .content_type(ContentType::ApplicationOctetStream);
    let response = request.send(&mut rx_buffer).await.map_err(Error::Send)?;
    Ok(response.status.0)
}
