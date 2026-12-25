use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn unique_dir(name: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("lan-debug-{name}-{nanos}"));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_exec(path: &std::path::Path, body: &str) {
    fs::write(path, body).unwrap();
    let mut perms = fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).unwrap();
}

fn fake_jlink_dir() -> std::path::PathBuf {
    let dir = unique_dir("fake-jlink");
    write_exec(
        &dir.join("JLinkExe"),
        "#!/bin/sh\ncat >/dev/null\necho 'J-Link[0]: Connection: USB, Serial number: 123456, ProductName: J-Link'\n",
    );
    write_exec(
        &dir.join("JLinkRemoteServerCLExe"),
        "#!/bin/sh\ntrap 'exit 0' TERM INT\nwhile true; do sleep 1; done\n",
    );
    write_exec(
        &dir.join("JLinkRTTLoggerExe"),
        "#!/bin/sh\n# last arg is capture file\nfor last; do true; done\n: > \"$last\"\ntrap 'exit 0' TERM INT\nwhile true; do sleep 1; done\n",
    );
    dir
}

#[test]
fn server_serves_embedded_ui_and_jlink_list() {
    let jlink_dir = fake_jlink_dir();
    let data_dir = unique_dir("data");
    let bind = "127.0.0.1:18080";

    let mut child = Command::new(env!("CARGO_BIN_EXE_lan-debug-server"))
        .args([
            "--bind",
            bind,
            "--jlink-path",
            jlink_dir.to_str().unwrap(),
            "--data-dir",
            data_dir.to_str().unwrap(),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start server");

    let mut ready = false;
    for _ in 0..50 {
        if std::net::TcpStream::connect(bind).is_ok() {
            ready = true;
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    if !ready {
        let _ = child.kill();
        panic!("server did not start");
    }

    let index = Command::new("curl")
        .args(["-fsS", &format!("http://{bind}/")])
        .output()
        .expect("curl index");
    assert!(index.status.success());
    let html = String::from_utf8_lossy(&index.stdout);
    assert!(html.contains("LAN-Debug-Server"));

    let css = Command::new("curl")
        .args([
            "-fsS",
            "-o",
            "/dev/null",
            "-w",
            "%{http_code}",
            &format!("http://{bind}/static/style.css"),
        ])
        .output()
        .expect("curl css");
    assert_eq!(String::from_utf8_lossy(&css.stdout), "200");

    let list = Command::new("curl")
        .args(["-fsS", &format!("http://{bind}/get_jlink_list")])
        .output()
        .expect("curl list");
    assert!(list.status.success());
    let body = String::from_utf8_lossy(&list.stdout);
    assert!(body.contains("\"123456\""), "body={body}");
    assert!(body.contains("\"server\":19011"), "body={body}");

    let set = Command::new("curl")
        .args([
            "-fsS",
            &format!("http://{bind}/set_device?sn=123456&device=STM32F103RC"),
        ])
        .output()
        .expect("curl set_device");
    assert!(set.status.success());

    let start = Command::new("curl")
        .args([
            "-fsS",
            &format!("http://{bind}/start_rtt?sn=123456&device=STM32F103RC"),
        ])
        .output()
        .expect("curl start_rtt");
    let start_body = String::from_utf8_lossy(&start.stdout);
    assert!(
        start_body.contains("\"status\":\"started\""),
        "body={start_body}"
    );

    let _ = Command::new("curl")
        .args(["-fsS", &format!("http://{bind}/stop_rtt?sn=123456")])
        .output();

    let _ = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status();
    let _ = child.wait();
    let _ = fs::remove_dir_all(jlink_dir);
    let _ = fs::remove_dir_all(data_dir);
}
