//! ./server/src/main.rs
//! 
//! 

use axum::{body::Bytes, extract::DefaultBodyLimit, http::{HeaderMap, StatusCode}, routing::post, Router};
use std::time::{SystemTime, UNIX_EPOCH};


async fn data(headers: HeaderMap, body: Bytes) -> StatusCode {
    println!("POST /data, {} Bytes, content-type: {:?}",
        body.len(), headers.get("content-type")
    );
    println!("{}", String::from_utf8_lossy(&body));
    StatusCode::OK
}


async fn image(body:Bytes) -> StatusCode {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let path = format!("image_{secs}.jpg");
    match std::fs::write(&path, &body) {
        Ok(()) => {
            println!("saved {path} ({} bytes)", body.len());
            StatusCode::OK
        }
        Err(e) => {
            eprintln!("write error: {e}");
            StatusCode::INTERNAL_SERVER_ERROR
        }
    }
}


#[tokio::main]
async fn main() {
    let app = Router::new()
        .route("/data", post(data))
        .route("/image", post(image))
        .layer(DefaultBodyLimit::max(10*1024*1024));

    let listener = tokio::net::TcpListener::bind("0.0.0.0:3000").await.unwrap();
    println!("listening on: 3000");
    axum::serve(listener, app).await.unwrap();
}
