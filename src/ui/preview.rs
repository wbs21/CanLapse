//! 实时预览抓帧线程。
//!
//! 构造后立即返回，首帧和后续帧都通过 `try_take()` 异步交给 UI 定时器；
//! UI 线程永远不等待 `PrintWindow`，避免目标窗口忙时把主界面卡住。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TryRecvError};
use std::sync::Arc;
use std::thread::JoinHandle;

use windows_sys::Win32::Foundation::HWND;

use crate::capture::ThumbnailCapture;
use crate::frame::Frame;
use crate::logline;

enum PreviewCmd {
    Grab,
    SetVisible(bool),
    Stop,
}

pub(super) struct PreviewWorker {
    tx: SyncSender<PreviewCmd>,
    rx: Receiver<Result<Frame, String>>,
    handle: Option<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
    /// 目标缩略图当前是否应可见（主窗最小化时暂停）。用原子量兜底，
    /// 避免队列满时 SetVisible 命令被 try_send 丢掉导致恢复后永远抓不到画面。
    visible: Arc<AtomicBool>,
}

impl PreviewWorker {
    pub(super) fn new(target: HWND, max_w: i32) -> Self {
        let (cmd_tx, cmd_rx) = sync_channel::<PreviewCmd>(4);
        let (frame_tx, frame_rx) = sync_channel::<Result<Frame, String>>(1);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = stop.clone();
        let visible = Arc::new(AtomicBool::new(true));
        let visible_worker = visible.clone();
        let target_raw = target as isize;
        let handle = std::thread::spawn(move || {
            unsafe {
                windows_sys::Win32::System::Threading::SetThreadPriority(
                    windows_sys::Win32::System::Threading::GetCurrentThread(),
                    -1,
                );
            }
            let target = target_raw as HWND;
            let mut cap = match ThumbnailCapture::new_scaled_preferred(target, max_w) {
                Ok(capture) => capture,
                Err(e) => {
                    send_latest_preview(&frame_tx, Err(e));
                    return;
                }
            };
            if stop_worker.load(Ordering::SeqCst) {
                return;
            }
            let initial = match cap.grab() {
                Ok(frame) => frame,
                Err(e) => {
                    send_latest_preview(&frame_tx, Err(e));
                    return;
                }
            };
            if stop_worker.load(Ordering::SeqCst)
                || !send_latest_preview(&frame_tx, Ok(initial.clone()))
            {
                return;
            }
            let mut previous = Some(initial);
            let mut next = Frame::new(0, 0, Vec::new());
            let mut cap_visible = true;
            while let Ok(cmd) = cmd_rx.recv() {
                // Drop 时命令队列可能塞满 Grab，Stop 无法入队；stop 标志保证
                // 当前抓帧一结束就退出，不再处理后面排队的抓帧。
                if stop_worker.load(Ordering::SeqCst) {
                    break;
                }
                match cmd {
                    PreviewCmd::SetVisible(visible) => {
                        let _ = cap.set_visible(visible);
                        cap_visible = visible;
                    }
                    PreviewCmd::Grab => {
                        if stop_worker.load(Ordering::SeqCst) {
                            break;
                        }
                        // 主窗不可见时丢弃排队的抓帧请求，避免 DWM 继续合成/占用 CPU。
                        if !visible_worker.load(Ordering::SeqCst) {
                            continue;
                        }
                        if !cap_visible {
                            if let Err(e) = cap.set_visible(true) {
                                send_latest_preview(&frame_tx, Err(e));
                                continue;
                            }
                            cap_visible = true;
                        }
                        if let Err(e) = cap.sync_source_size() {
                            send_latest_preview(&frame_tx, Err(e));
                            continue;
                        }
                        let result = match &previous {
                            Some(frame) => cap
                                .grab_if_changed(frame, 0.0, &mut next)
                                .map(|changed| changed.then(|| next.clone())),
                            None => cap.grab_into(&mut next).map(|_| Some(next.clone())),
                        };
                        match result {
                            Ok(Some(frame)) => {
                                if send_latest_preview(&frame_tx, Ok(frame.clone())) {
                                    previous = Some(frame);
                                }
                            }
                            Ok(None) => {}
                            Err(e) => {
                                send_latest_preview(&frame_tx, Err(e));
                            }
                        }
                    }
                    PreviewCmd::Stop => break,
                }
            }
        });
        Self {
            tx: cmd_tx,
            rx: frame_rx,
            handle: Some(handle),
            stop,
            visible,
        }
    }

    pub(super) fn request_frame(&self) {
        let _ = self.tx.try_send(PreviewCmd::Grab);
    }

    pub(super) fn set_visible(&self, visible: bool) {
        self.visible.store(visible, Ordering::SeqCst);
        let _ = self.tx.try_send(PreviewCmd::SetVisible(visible));
    }

    pub(super) fn is_finished(&self) -> bool {
        self.handle.as_ref().map_or(true, |h| h.is_finished())
    }

    pub(super) fn try_take(&self) -> Option<Result<Frame, String>> {
        match self.rx.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err("预览抓帧线程已退出".into())),
        }
    }
}

fn send_latest_preview(
    tx: &SyncSender<Result<Frame, String>>,
    result: Result<Frame, String>,
) -> bool {
    tx.try_send(result).is_ok()
}

impl Drop for PreviewWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.tx.try_send(PreviewCmd::Stop);
        if let Some(handle) = self.handle.take() {
            if !super::wait_handle(&handle, std::time::Duration::from_secs(2)) {
                logline!("[preview] 抓帧线程收尾超时，转为后台退出");
                return;
            }
            let _ = handle.join();
        }
    }
}
