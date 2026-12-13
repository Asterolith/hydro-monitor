//! ./server/src/main.rs
//! 
//! 

use axum::{Router, body::Bytes, http::{HeaderMap, StatusCode}, routing::post};


async fn data(headers: HeaderMap, body: Bytes) -> StatusCode {
    println!("POST /data, {} Bytes, content-type: {:?}",
        body.len(), headers.get("content-type")
    );
    println!("{}", String::from_utf8_lossy(&body));
    StatusCode::OK
}


#[tokio::main]
async fn main() {
    let app = Router::new().route("/data", post(data));
    let listener = tokio::net::TcpListener::bind("0.0.0.0:3000").await.unwrap();
    println!("listening on: 3000");
    axum::serve(listener, app).await.unwrap();

}