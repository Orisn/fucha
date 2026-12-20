//! Simulated engine. Never reads a path, opens a socket or touches the clipboard.
use crate::model::*;

const MIB: u64 = 1 << 20;

pub fn fixture() -> List {
    let categories = [
        "General",
        "Documents",
        "Compressed",
        "Video",
        "Programs",
        "Music",
        "Torrents",
    ]
    .into_iter()
    .map(|key| Category {
        key: key.into(),
        name: key.into(),
    })
    .collect();
    let rows = [
        (
            "海上观星指南.pdf",
            "Documents",
            Status::Downloading,
            126,
            67,
            2,
        ),
        (
            "StarRaft-Studio.zip",
            "Compressed",
            Status::Downloading,
            784,
            206,
            7,
        ),
        ("天河延时摄影.mp4", "Video", Status::Stopped, 2430, 1360, 0),
        ("河港环境音.flac", "Music", Status::Queued, 36, 0, 0),
        ("八月航线图.pdf", "Documents", Status::Complete, 8, 8, 0),
        ("星图素材包.zip", "Compressed", Status::Error, 203, 64, 0),
        ("阅读器安装包.exe", "Programs", Status::Complete, 93, 93, 0),
    ];
    let downloads = rows
        .into_iter()
        .enumerate()
        .map(|(i, (file, cat, status, size, done, speed))| Download {
            id: i as u64 + 1,
            file: file.into(),
            url: format!("https://sky.example.invalid/{file}"),
            path: format!("演示目录 / {file}"),
            category: cat.into(),
            status,
            size: Some(size * MIB),
            downloaded: done * MIB,
            added: Some(format!("今天 09:{:02}", 45 - i * 5)),
            speed: speed * MIB,
            error: (status == Status::Error).then(|| "连接超时，点继续重试".into()),
        })
        .collect();
    List {
        downloads,
        categories,
        speed: 9 * MIB,
        free: Some(72 * MIB * 1024),
        default_dir: String::new(),
        queues: vec![
            Queue {
                name: "Main download queue".into(),
                running: false,
                ids: vec![4],
            },
            Queue {
                name: "Synchronization queue".into(),
                running: false,
                ids: vec![],
            },
        ],
    }
}
pub fn tick(list: &mut List) {
    for item in &mut list.downloads {
        if item.status != Status::Downloading {
            continue;
        }
        item.downloaded = item.downloaded.saturating_add(item.speed);
        if let Some(size) = item.size
            && item.downloaded >= size
        {
            item.downloaded = size;
            item.status = Status::Complete;
            item.speed = 0;
        }
    }
    total(list);
}
fn total(list: &mut List) {
    list.speed = list.downloads.iter().map(|d| d.speed).sum();
}
pub fn apply(list: &mut List, next_id: &mut u64, cmd: &Command) -> Result<String, String> {
    let result = match cmd {
        Command::Add(add) => {
            let url = add.validate()?;
            let name = if !add.name.is_empty() {
                add.name.clone()
            } else if url.scheme() == "magnet" {
                url.query_pairs()
                    .find(|(k, _)| k == "dn")
                    .map(|(_, n)| n.into_owned())
                    .unwrap_or_else(|| "磁力链接".into())
            } else {
                url.path_segments()
                    .and_then(|mut path| path.next_back())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("新下载")
                    .into()
            };
            let cat = add.category.clone().unwrap_or_else(|| {
                if url.scheme() == "magnet" {
                    "Torrents"
                } else {
                    "General"
                }
                .into()
            });
            let id = *next_id;
            *next_id += 1;
            list.downloads.insert(
                0,
                Download {
                    id,
                    file: name.clone(),
                    url: add.url.clone(),
                    category: cat,
                    path: format!(
                        "{}/{}",
                        if add.dir.is_empty() {
                            "演示目录"
                        } else {
                            &add.dir
                        },
                        name
                    ),
                    status: if add.later {
                        Status::Queued
                    } else {
                        Status::Downloading
                    },
                    size: Some(250 * MIB),
                    downloaded: 0,
                    added: Some("刚刚".into()),
                    error: None,
                    speed: if add.later { 0 } else { 3 * MIB },
                },
            );
            if add.later
                && let Some(q) = list.queues.first_mut()
            {
                q.ids.push(id);
            }
            "已添加模拟任务，未发起下载".into()
        }
        Command::Act(action, ids) => {
            let mut result = Done::default();
            for &id in ids {
                if let Some(item) = list
                    .downloads
                    .iter_mut()
                    .find(|item| item.id == id && action.available(item.status))
                {
                    match action {
                        Action::Start => {
                            item.speed = 3 * MIB;
                            item.error = None;
                            item.status = Status::Downloading;
                        }
                        Action::Pause => {
                            item.speed = 0;
                            item.status = Status::Stopped;
                        }
                        Action::Remove | Action::Delete => {
                            list.downloads.retain(|d| d.id != id);
                            for q in &mut list.queues {
                                q.ids.retain(|&n| n != id);
                            }
                        }
                    }
                    result.done.push(id);
                } else {
                    result.skipped.push(Skipped {
                        id,
                        why: "任务不存在或状态已改变".into(),
                    });
                }
            }
            result.describe()
        }
        Command::Queue { start, name } => {
            let queue = list
                .queues
                .iter_mut()
                .find(|q| q.name == *name)
                .ok_or("队列已不存在")?;
            queue.running = *start;
            for item in list
                .downloads
                .iter_mut()
                .filter(|d| queue.ids.contains(&d.id))
            {
                if *start && Action::Start.available(item.status) {
                    item.status = Status::Downloading;
                    item.speed = 3 * MIB;
                    item.error = None;
                } else if !start && item.status == Status::Downloading {
                    item.status = Status::Stopped;
                    item.speed = 0;
                }
            }
            if *start {
                "已启动模拟队列"
            } else {
                "已停止模拟队列"
            }
            .into()
        }
    };
    total(list);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn simulated_queue_and_download_lifecycle() {
        let mut list = fixture();
        let mut id = 8;
        let cmd = Command::Add(Add {
            url: "https://example.invalid/a".into(),
            later: true,
            ..Add::default()
        });
        apply(&mut list, &mut id, &cmd).unwrap();
        assert_eq!(list.downloads[0].status, Status::Queued);
        let start = Command::Queue {
            start: true,
            name: list.queues[0].name.clone(),
        };
        assert_eq!(start.payload()["action"], "start_queue");
        apply(&mut list, &mut id, &start).unwrap();
        tick(&mut list);
        assert_eq!(list.downloads[0].downloaded, 3 * MIB);
        let act = |a| Command::Act(a, vec![8]);
        assert!(
            apply(&mut list, &mut id, &act(Action::Delete))
                .unwrap()
                .contains("跳过")
        );
        apply(&mut list, &mut id, &act(Action::Pause)).unwrap();
        tick(&mut list);
        assert_eq!(list.downloads[0].downloaded, 3 * MIB);
        apply(&mut list, &mut id, &act(Action::Start)).unwrap();
        for _ in 0..100 {
            tick(&mut list);
        }
        assert_eq!(list.downloads[0].progress(), Some(1.0));
        apply(&mut list, &mut id, &act(Action::Remove)).unwrap();
        assert!(!list.queues[0].ids.contains(&8));
    }

    #[test]
    fn names_urls_status_and_category() {
        let list = fixture();
        assert_eq!(
            Filter::Category("Documents".into()).indices(&list, " .PDF ", &Arrivals::default()),
            [0, 4]
        );
        assert_eq!(
            Filter::Status(Status::Error).indices(&list, "SKY.EXAMPLE", &Arrivals::default()),
            [5]
        );
        assert!(
            Filter::All
                .indices(&list, "不存在", &Arrivals::default())
                .is_empty()
        );
        let mut item = list.downloads[0].clone();
        item.size = Some(0);
        assert_eq!(item.progress(), None);
        item.size = Some(1);
        assert_eq!(item.progress(), Some(1.));
    }

    #[test]
    fn safe_launch_and_supported_addresses() {
        assert_eq!(
            Mode::parse(&[]).unwrap(),
            if cfg!(feature = "standalone") {
                Mode::Owned
            } else {
                Mode::Demo
            }
        );
        assert_eq!(Mode::parse(&["--owned-dev".into()]).unwrap(), Mode::Owned);
        assert!(Mode::parse(&["--live".into(), "--mock".into()]).is_err());
        for url in [
            "file:///tmp/a",
            "https://",
            "magnet:?dn=abc",
            "javascript:alert(0)",
            "http://example.invalid/\nt",
        ] {
            assert!(
                Add {
                    url: url.into(),
                    ..Add::default()
                }
                .validate()
                .is_err()
            );
        }
        for url in [
            "https://example.invalid",
            "ftp://example.invalid/f",
            "magnet:?xt=urn:btih:123",
        ] {
            assert!(
                Add {
                    url: url.into(),
                    ..Add::default()
                }
                .validate()
                .is_ok()
            );
        }
    }
}
