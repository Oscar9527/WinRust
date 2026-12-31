use super::*;
use crate::performance::options::{self, Metric, Metrics};

fn group(title: &str, metrics: &'static [Metric]) -> Row {
    let use_now = Metrics::current();
    let labels = metrics.iter().map(|m| m.name().to_owned()).collect();
    let mask = metrics.iter().enumerate().fold(0u32, |bits, (n, &m)| bits | ((use_now.has(m) as u32) << n));
    Row::new(title, Kind::Metrics(labels, mask), move |index| {
        if let Some(&m) = metrics.get(index) {
            Metrics::current().toggle(m);
            unsafe {
                relook(true);
            }
        }
    })
}

pub(super) fn rows() -> Vec<Row> {
    let enabled = opt(Opt::NoPerformance) == 0;
    let mut rows = vec![toggle(
        t!("Показать на панели","Show in Dock",ja:"Dock に表示",pt:"Mostrar no Dock",zh:"在 Dock 中显示"),
        enabled,
        || {
            flip(Opt::NoPerformance);
            unsafe {
                relook(true);
            }
        },
    )];
    if !enabled {
        return rows;
    }
    let intervals = [1u32, 2, 5].map(|seconds| (seconds, tf!("{} с","{} s",ja:"{} 秒",pt:"{} s",zh:"{} 秒",seconds)));
    rows.push(choice(
        t!("Обновлять","Refresh every",ja:"更新間隔",pt:"Intervalo",zh:"刷新间隔"),
        &intervals,
        options::interval_ms() / 1000,
        |seconds| {
            set_opt(Opt::SampleInterval, if seconds == 2 { 0 } else { seconds });
            unsafe {
                relook(false);
            }
        },
    ));
    rows.push(head(t!("Показатели на панели","Readings on the Dock",ja:"表示する項目",pt:"Indicadores na barra",zh:"底栏显示项目 · 可多选")));
    rows.extend([
        group("CPU", &options::CPU),
        group("GPU", &options::GPU),
        group(t!("Память","Memory",ja:"メモリ",pt:"Memória",zh:"内存"),&options::RAM),
        toggle(Metric::Discharge.name(),Metrics::current().has(Metric::Discharge),||{
            Metrics::current().toggle(Metric::Discharge);
            unsafe {relook(true);}
        }).hint(t!("Только от батареи","On battery power only",ja:"バッテリー駆動時のみ",pt:"Só com a bateria",zh:"仅在电池供电时读数")),
    ]);
    rows.push(head(t!("Датчики","Sensors",ja:"センサー",pt:"Sensores",zh:"传感器")));
    if performance::cpu_sensor::bundled() {
        rows.push(toggle(t!("Автозапуск датчика CPU","Automatic CPU sensor",ja:"CPU センサーの自動起動",pt:"Sensor automático da CPU",zh:"自动启动 CPU 传感器"),opt(Opt::NoCpuSensor)==0,||{
            flip(Opt::NoCpuSensor);
            unsafe {relook(false);}
        }).hint(t!("Требуются права администратора","Requires administrator permission",ja:"管理者の許可が必要",pt:"Requer administrador",zh:"温度与功耗可能需要管理员授权")));
    }
    rows.push(Row::new(t!("Вернуть стандартный набор","Restore default readings",ja:"表示項目をリセット",pt:"Restaurar indicadores",zh:"恢复默认监控项目"),Kind::Action,|_|{
        set_opt(Opt::Metrics,0);
        set_opt(Opt::SampleInterval,0);
        unsafe {relook(true);}
    }).hint(t!("Разрешения не меняются","Keeps sensor permission settings",ja:"センサー権限はそのまま",pt:"Mantém as permissões",zh:"保留传感器授权设置")));
    rows
}
