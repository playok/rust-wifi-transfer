//! Lightweight runtime i18n. Korean is the default; English is optional.
//!
//! Strings are keyed by their Korean source text so call sites stay readable
//! and untranslated strings fall back to Korean automatically.

use std::sync::atomic::{AtomicU8, Ordering};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Language {
    #[default]
    Korean,
    English,
}

impl Language {
    /// Label shown in the settings dialog.
    pub fn label(self) -> &'static str {
        match self {
            Language::Korean => "한국어",
            Language::English => "English",
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Language::Korean => "ko",
            Language::English => "en",
        }
    }

    pub fn all() -> [Language; 2] {
        [Language::Korean, Language::English]
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn set_language(lang: Language) {
    CURRENT.store(lang as u8, Ordering::Relaxed);
}

pub fn language() -> Language {
    match CURRENT.load(Ordering::Relaxed) {
        1 => Language::English,
        _ => Language::Korean,
    }
}

/// Translate a static Korean string for a specific language.
pub fn translate(lang: Language, ko: &'static str) -> &'static str {
    if lang == Language::Korean {
        return ko;
    }
    match ko {
        " · 상위 6개" => " · top 6",
        "'보내기' 메뉴 설정 실패" => "'Send to' menu setup failed",
        "'보내기' 메뉴에 추가했습니다. 전송 후 '제거'로 정리할 수 있습니다." => "Added to the 'Send to' menu. Use 'Remove' when you are done.",
        "'보내기' 메뉴에서 제거했습니다" => "Removed from the 'Send to' menu",
        "GUI 초기화 실패" => "Failed to initialize the GUI",
        "IP를 입력하세요" => "Enter an IP address",
        "Noise 암호화" => "Noise encryption",
        "PC 선택" => "Select a PC",
        "PIN은 연결할 때마다 필요합니다. 한 번 연결하면 앱을 켜 둔 동안 유지됩니다." => "The PIN is required each time you connect. The connection stays while the app is running.",
        "PIN을 한 번만 입력하면 이후에는 자동으로 연결됩니다" => "Enter the PIN once; the connection is kept until the app closes",
        "Rust WiFi Transfer 시작 실패" => "Failed to start Rust WiFi Transfer",
        "Rust WiFi Transfer가 이미 실행 중입니다. 작업 표시줄의 창을 확인하세요." => "Rust WiFi Transfer is already running. Check its window in the taskbar.",
        "TCP plain (실험)" => "TCP plain (experimental)",
        "TCP+Noise / TCP plain 전송 속도를 상대 PC와 측정합니다" => "Measure TCP+Noise / TCP plain throughput against the peer",
        "UDP 브로드캐스트로 기기 검색" => "Discover devices via UDP broadcast",
        "mDNS로 기기 검색" => "Discover devices via mDNS",
        "{active}개 진행 중" => "{active} active",
        "{parallel}개 병렬 연결" => "{parallel} parallel connections",
        "{peer_name} 연결됨" => "{peer_name} connected",
        "{peer_name} 전송 대기열에 추가" => "Queued a transfer to {peer_name}",
        "{}  ({}) · PIN 필요" => "{}  ({}) · PIN required",
        "{}  ·  {}  ·  지문 {}" => "{}  ·  {}  · fingerprint {}",
        "{}  ·  수신 포트 {}" => "{}  ·  receive port {}",
        "{} · {} 연결 · {} MiB" => "{} · {} connections · {} MiB",
        "{} · 연결 필요 (PIN 1회)" => "{} · connection required (PIN)",
        "{} · 파일을 놓으면 PIN을 한 번 입력하고 연결합니다" => "{} · dropping files asks for the PIN once, then connects",
        "{} 연결 중…" => "Connecting to {}…",
        "{} 준비 중" => "Preparing {}",
        "{}가 연결되지 않아 대기열에서 제외했습니다" => "Removed {} from the queue (not connected)",
        "{}가 오프라인이라 대기열에서 제외했습니다" => "Removed {} from the queue (offline)",
        "{}개 파일 · {}" => "{} files · {}",
        "{}개 항목" => "{} items",
        "{}개 항목을 끌어다 놓았습니다" => "Dropped {} items",
        "{}개 항목을 전송합니다" => "Sending {} items",
        "{}개{}" => "{}{}",
        "{}건" => "{}",
        "{}대" => "{}",
        "{}에 연결 중…" => "Connecting to {}…",
        "{}의 화면에 표시된 6자리 PIN을 입력하세요." => "Enter the 6-digit PIN shown on {}.",
        "{}초 후 갱신" => "refreshes in {}s",
        "· '보내기' 메뉴는 필요할 때만 추가" => "· add the 'Send to' menu only when needed",
        "· {} / {} 파일" => "· {} / {} files",
        "· 같은 네트워크에서 자동 검색" => "· auto-discovered on the same network",
        "· 남은 시간 {}" => "· {} remaining",
        "· 안 되면 IP로 직접 연결" => "· if that fails, connect by IP",
        "· 연결 {connected_count}" => "· {connected_count} connected",
        "· 취소 중…" => "· Canceling…",
        "← 전송으로" => "← Back to transfers",
        "● PIN 입력" => "● PIN entry",
        "● 미연결" => "● Not connected",
        "● 선택 · 미연결" => "● Selected · not connected",
        "● 선택 · 연결됨" => "● Selected · connected",
        "● 연결 중" => "● Connecting",
        "● 연결됨" => "● Connected",
        "● 오프라인" => "● Offline",
        "✓ 이미 최신 상태라 건너뛰었습니다" => "✓ Already up to date (skipped)",
        "가장 빠른 안전 설정 적용" => "Apply fastest safe settings",
        "검색된 PC가 없습니다. 아래 'IP로 연결'로 상대 PC를 추가하세요." => "No PCs found. Add one with 'Connect by IP' below.",
        "결과" => "Results",
        "네트워크 런타임이 종료되었습니다" => "The network runtime has stopped",
        "놓으면 바로 전송됩니다" => "Drop to send now",
        "다른 PC의 평문 데이터 요청 허용 (수신)" => "Allow plaintext data requests from peers (receive)",
        "대기 {}" => "Queued {}",
        "대상 PC" => "Target PC",
        "동시 연결 수" => "Parallel connections",
        "드래그 앤 드롭" => "Drag & drop",
        "등록됨" => "Added",
        "먼저 PC를 PIN으로 연결하세요" => "Connect the PC with its PIN first",
        "먼저 주변 PC 목록에서 이 PC를 PIN으로 연결하세요." => "Connect this PC from the nearby list with its PIN first.",
        "모두 비우기" => "Clear all",
        "미등록" => "Not added",
        "받기 폴더" => "Receive folder",
        "받기 폴더 생성 실패" => "Failed to create the receive folder",
        "받기 폴더 열기" => "Open receive folder",
        "받는 PC · {}" => "Receiving PC · {}",
        "받는 PC를 선택하세요" => "Select a receiving PC",
        "받음" => "Received",
        "방식" => "Method",
        "방식·연결 수·범위를 하나 이상 선택하세요" => "Select at least one method, connection count, and range",
        "방화벽 규칙 추가" => "Add firewall rule",
        "방화벽 규칙 추가 창을 열었습니다" => "Opened the firewall rule window",
        "방화벽 설정 실패" => "Firewall setup failed",
        "방화벽 설정 실패: {e}" => "Firewall setup failed: {e}",
        "방화벽 설정은 Windows에서만 지원합니다" => "Firewall setup is only supported on Windows",
        "범위" => "Range",
        "벤치마크 결과를 전송 설정에 적용했습니다" => "Applied the benchmark result to the transfer settings",
        "보냄" => "Sent",
        "복사" => "Copy",
        "빠른 연결" => "Quick connect",
        "삭제" => "Delete",
        "삭제한 기기는 다음 연결 시 PIN을 다시 입력해야 합니다." => "Deleted devices must enter the PIN again on the next connection.",
        "상대 PC 주소가 없습니다. 다시 검색해 주세요" => "No peer address. Please scan again.",
        "상대 PC가 오프라인입니다" => "The peer is offline",
        "상대 PC에서 앱을 실행하세요" => "Start the app on the other PC",
        "상대 PC와 실제 전송 경로를 측정합니다 · 파일은 저장되지 않습니다" => "Measure the real transfer path to the peer · no files are stored",
        "상위만" => "Top only",
        "새 기기 페어링 허용" => "Allow pairing new devices",
        "서버 재시작" => "Restart server",
        "선택한 PC가 오프라인입니다" => "The selected PC is offline",
        "선택한 PC를 찾을 수 없습니다" => "The selected PC was not found",
        "설정" => "Settings",
        "설정 저장 실패" => "Failed to save settings",
        "설정 파일: {}" => "Settings file: {}",
        "설정을 저장했습니다" => "Settings saved",
        "속도 {}" => "Speed {}",
        "송수신 합계" => "Sent + received",
        "수동" => "Manual",
        "수신 시작 중…" => "Starting receiver…",
        "수신 오류" => "Receive error",
        "수신 중  :{}" => "Receiving  :{}",
        "수신 포트" => "Receive port",
        "시간" => "Time",
        "시작 실패" => "Failed to start",
        "실시간 스트리밍" => "Live streaming",
        "실패" => "Failed",
        "실행 중인 Rust WiFi Transfer에 파일을 전달하지 못했습니다." => "Could not hand the files to the running Rust WiFi Transfer.",
        "실험 기능" => "Experimental",
        "아직 전송 기록이 없습니다" => "No transfers yet",
        "암호화 P2P" => "Encrypted P2P",
        "어느 PC로 보낼까요?" => "Which PC should receive these?",
        "없음" => "None",
        "연결" => "Connect",
        "연결 수" => "Connections",
        "연결 실패: {message}" => "Connection failed: {message}",
        "연결 중…" => "Connecting…",
        "연결을 취소했습니다" => "Connection canceled",
        "연결하는 중…" => "Connecting…",
        "열기" => "Open",
        "예: 192.168.0.20 (기본 포트 사용)" => "e.g. 192.168.0.20 (default port)",
        "오류" => "Error",
        "오프라인" => "Offline",
        "온라인 PC가 없습니다. 왼쪽에서 'IP로 연결'을 사용하세요." => "No online PCs. Use 'Connect by IP' on the left.",
        "완료" => "Done",
        "왼쪽에서 받는 PC를 먼저 선택하세요" => "Select a receiving PC on the left first",
        "이 PC" => "This PC",
        "이 PC 이름" => "This PC's name",
        "이름 충돌" => "Name conflicts",
        "이미 연결을 진행 중입니다" => "A connection is already in progress",
        "이번 세션" => "This session",
        "작업 범위 (MiB)" => "Work range (MiB)",
        "적용" => "Apply",
        "적용: {} · {} 연결 · {} MiB" => "Applied: {} · {} connections · {} MiB",
        "적용할 안전한 측정 결과가 없습니다" => "No safe measurement to apply",
        "전송" => "Transfers",
        "전송 대기열" => "Transfer queue",
        "전송 또는 대기열이 끝난 뒤 측정할 수 있습니다" => "Wait for transfers and the queue to finish",
        "전송 랩" => "Transport Lab",
        "전송 랩 · 방식 벤치마크" => "Transport Lab · benchmark",
        "전송/대기열 완료 후 측정 가능" => "Available after transfers/queue finish",
        "전송할 파일 선택" => "Select files to send",
        "전송할 폴더 선택" => "Select a folder to send",
        "전체 보기" => "Show all",
        "제거" => "Remove",
        "주변 PC" => "Nearby PCs",
        "주변 PC를 찾는 중" => "Looking for nearby PCs",
        "주소 형식이 올바르지 않습니다" => "Invalid address format",
        "준비 중 · {} · {}개 항목" => "Preparing · {} · {} items",
        "지문 {fingerprint}" => "Fingerprint {fingerprint}",
        "지문 {fp}" => "Fingerprint {fp}",
        "진행 중" => "Active",
        "찾아보기" => "Browse",
        "처리량" => "Throughput",
        "최근 로그  ·  {}" => "Recent logs  ·  {}",
        "추가" => "Add",
        "취소" => "Cancel",
        "측정 시작" => "Start test",
        "측정 완료" => "Test complete",
        "측정을 취소했습니다" => "Test canceled",
        "측정할 PC가 없습니다" => "No PC to test",
        "측정할 PC를 선택하세요" => "Select a PC to test",
        "크기와 수정 시간이 같으면 건너뛰기 (재전송 빠름)" => "Skip files with the same size and mtime (faster re-sends)",
        "탐색기 '보내기'" => "Explorer 'Send to'",
        "탐색기 '보내기'에서 {}개 항목을 받았습니다" => "Received {} items from Explorer 'Send to'",
        "탐색기 보내기" => "Explorer Send to",
        "테스트 크기" => "Test size",
        "파일 데이터를 평문으로 전송 (발신)" => "Send file data in plaintext (outgoing)",
        "파일 선택" => "Select files",
        "파일 우클릭 → 보내기" => "Right-click a file → Send to",
        "파일/폴더 우클릭 → 보내기 → Rust WiFi Transfer (Windows 11은 '추가 옵션 보기')" => "Right-click a file/folder → Send to → Rust WiFi Transfer (Windows 11: 'Show more options')",
        "파일/폴더를 창에 끌어다 놓으면 선택한 PC로 바로 전송합니다." => "Drag files/folders onto the window to send them to the selected PC.",
        "파일을 끌어다 놓거나 탐색기에서 '보내기'를 사용하세요" => "Drag files here or use 'Send to' in Explorer",
        "파일을 끌어다 놓으세요" => "Drop files here",
        "페어링 PIN" => "Pairing PIN",
        "페어링 PIN 복사" => "Copy pairing PIN",
        "페어링된 기기" => "Paired devices",
        "페어링된 기기를 삭제했습니다" => "Paired device deleted",
        "평문 모드는 인증만 유지하고 파일 내용은 암호화하지 않습니다. 신뢰된 사설 LAN에서만 사용하세요." => "Plaintext mode keeps authentication but does not encrypt file data. Use it only on a trusted private LAN.",
        "평문 실험" => "Plaintext (experimental)",
        "평문 측정은 상대 PC 설정의 '평문 데이터 허용'이 켜져 있어야 합니다." => "Plaintext benchmarks require 'Allow plaintext data' on the peer.",
        "포트/이름/검색 설정은 적용 후 수신 서버를 재시작해야 반영됩니다." => "Port/name/discovery changes apply after the receiver restarts.",
        "폴더 생성 실패" => "Failed to create folder",
        "폴더 선택" => "Select folder",
        "폴더 열기" => "Open folder",
        "한 번에 최대 40개 조합까지 측정할 수 있습니다" => "Up to 40 combinations per run",
        "현재 속도" => "Current speed",
        "현재 전송" => "Current transfer",
        "현재 전송 · 대기 {queue_len}" => "Current · {queue_len} queued",
        "＋  IP로 직접 연결" => "+  Connect by IP",
        "언어" => "Language",
        "이름 바꿔 저장" => "Rename",
        "덮어쓰기" => "Overwrite",
        "건너뛰기" => "Skip",
        "PIN이 올바르지 않습니다" => "Incorrect PIN",
        "{} 연결 및 페어링 완료" => "{} connected and paired",
        "{} 연결됨" => "{} connected",
        "기기 검색을 시작하지 못했습니다" => "Failed to start device discovery",
        "네트워크 런타임 생성 실패" => "Failed to create the network runtime",
        "다른 전송이 진행 중입니다" => "Another transfer is in progress",
        "데이터 검증 실패 (offset {}, len {})" => "Data verification failed (offset {}, len {})",
        "데이터 수신 시간 초과" => "Timed out waiting for data",
        "데이터 순서 오류" => "Data ordering error",
        "데이터 연결이 모두 끊겼습니다" => "All data connections were lost",
        "데이터가 예약된 범위를 초과했습니다" => "Data exceeded the reserved range",
        "받기 실패: {} · {}" => "Receive failed: {} · {}",
        "받기 완료: {} · {} · {}" => "Received: {} · {} · {}",
        "범위 재시도 한도 초과 (seq {})" => "Range retry limit exceeded (seq {})",
        "벤치마크는 PIN 페어링된 기기에서만 실행할 수 있습니다. 먼저 파일을 한 번 전송해 페어링하세요." => "Benchmarks require a PIN-paired device. Send a file once to pair first.",
        "변경된 파일이 없습니다 (동일 파일 건너뜀)" => "Nothing changed (identical files skipped)",
        "상대 PC가 평문 데이터를 허용하지 않습니다 (설정 → 평문 허용)" => "The peer does not allow plaintext data (Settings → allow plaintext)",
        "상대 PC가 평문 데이터를 허용하지 않아 암호화 전송으로 전환합니다" => "The peer does not allow plaintext data; switching to encrypted transfer",
        "상대 PC에 연결할 수 없습니다" => "Cannot connect to the peer",
        "상대 PC에서 새 기기 연결을 허용하지 않았습니다. 상대 PC 설정에서 페어링을 허용하세요." => "The peer does not allow new devices. Allow pairing in its settings.",
        "상대 기기 ID가 일치하지 않습니다" => "Peer ID does not match",
        "상대 기기 ID와 공개키가 일치하지 않습니다 (보안 경고)" => "Peer ID does not match its public key (security warning)",
        "상대 기기 공개키가 이전과 다릅니다" => "The peer's public key changed",
        "상대 기기의 공개키가 이전과 다릅니다 (보안 경고)" => "The peer's public key changed since last time (security warning)",
        "상대 응답 시간 초과" => "The peer did not respond in time",
        "상대 주소를 찾을 수 없습니다" => "No peer address found",
        "상대가 연결을 거부했습니다" => "The peer refused the connection",
        "상대가 취소했습니다" => "The peer canceled",
        "송신측 읽기 실패: {}" => "Sender read failed: {}",
        "수동 연결 실패" => "Manual connection failed",
        "수동 주소로 PC를 찾았습니다" => "Found a PC at the manual address",
        "수신 대기 중 · 포트 {}" => "Listening · port {}",
        "수신 서버를 시작하지 못했습니다" => "Failed to start the receive server",
        "수신 준비 실패: {}" => "Failed to prepare the receive: {}",
        "수신을 시작할 수 없습니다" => "Cannot start receiving",
        "스캔 중: {}개 항목" => "Scanning: {} items",
        "예상치 못한 데이터 프레임: {}" => "Unexpected data frame: {}",
        "이 PC는 새 기기 페어링을 허용하지 않습니다" => "This PC does not allow pairing new devices",
        "이미 페어링 처리가 끝난 연결입니다" => "This connection has already finished pairing",
        "저장 공간이 부족합니다 (필요 {}, 남음 {})" => "Not enough free space (need {}, available {})",
        "전송 시작: {}개 파일 · {} (연결 {}개)" => "Transfer started: {} files · {} ({} connections)",
        "전송 실패" => "Transfer failed",
        "전송 완료" => "Transfer complete",
        "전송이 중단되었습니다" => "The transfer was interrupted",
        "취소됨" => "Canceled",
        "탐색기 '보내기' 수신을 시작하지 못했습니다" => "Failed to start receiving Explorer 'Send to'",
        "페어링 시도가 너무 많습니다. 잠시 후 다시 시도하세요" => "Too many pairing attempts. Try again later.",
        "페어링 완료: {} · {}" => "Paired: {} · {}",
        "한 번에 128개까지만 보낼 수 있습니다. 상위 폴더를 통째로 선택하세요." => "You can send up to 128 roots at once. Select the parent folder instead.",
        _ => ko,
    }
}

/// Translate a static Korean string using the current language.
pub fn t(ko: &'static str) -> &'static str {
    translate(language(), ko)
}

/// Translate and fill `{}` placeholders in order.
pub fn tf(template: &'static str, args: &[String]) -> String {
    tf_lang(language(), template, args)
}

pub fn tf_lang(lang: Language, template: &'static str, args: &[String]) -> String {
    let translated = translate(lang, template);
    if !translated.contains("{}") {
        return translated.to_string();
    }
    let mut out = String::with_capacity(translated.len() + args.len() * 8);
    let mut parts = translated.split("{}");
    if let Some(first) = parts.next() {
        out.push_str(first);
    }
    for (i, part) in parts.enumerate() {
        if let Some(arg) = args.get(i) {
            out.push_str(arg);
        }
        out.push_str(part);
    }
    out
}

/// Translate and fill named placeholders like `{name}`.
pub fn tfn(template: &'static str, args: &[(&str, String)]) -> String {
    tfn_lang(language(), template, args)
}

pub fn tfn_lang(lang: Language, template: &'static str, args: &[(&str, String)]) -> String {
    let mut out = translate(lang, template).to_string();
    for (name, value) in args {
        out = out.replace(&format!("{{{name}}}"), value);
    }
    out
}

#[macro_export]
macro_rules! t {
    ($key:literal) => {
        $crate::i18n::t($key)
    };
}

#[macro_export]
macro_rules! tf {
    ($key:literal $(, $arg:expr)* $(,)?) => {{
        let args: Vec<String> = vec![$( ($arg).to_string() ),*];
        $crate::i18n::tf($key, &args)
    }};
}

#[macro_export]
macro_rules! tfn {
    ($key:literal $(, $name:ident = $val:expr)* $(,)?) => {{
        let args: Vec<(&str, String)> =
            vec![$( (stringify!($name), ($val).to_string()) ),*];
        $crate::i18n::tfn($key, &args)
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_and_falls_back() {
        assert_eq!(translate(Language::Korean, "설정"), "설정");
        assert_eq!(translate(Language::English, "설정"), "Settings");
        assert_eq!(
            translate(Language::English, "번역되지 않은 문자열"),
            "번역되지 않은 문자열"
        );
    }

    #[test]
    fn fills_placeholders() {
        let args = vec!["3".to_string(), "1.2 MB".to_string()];
        assert_eq!(
            tf_lang(Language::Korean, "{}개 파일 · {}", &args),
            "3개 파일 · 1.2 MB"
        );
        assert_eq!(
            tf_lang(Language::English, "{}개 파일 · {}", &args),
            "3 files · 1.2 MB"
        );
        let named = vec![("peer_name", "PC".to_string())];
        assert_eq!(
            tfn_lang(Language::English, "{peer_name} 연결됨", &named),
            "PC connected"
        );
    }

    #[test]
    fn language_roundtrips_through_serde() {
        let en = serde_json::to_string(&Language::English).unwrap();
        assert_eq!(en, "\"English\"");
        let ko: Language = serde_json::from_str("\"Korean\"").unwrap();
        assert_eq!(ko, Language::Korean);
        assert_eq!(Language::default(), Language::Korean);
    }
}
