#pragma once

#include <QHash>
#include <QHostAddress>
#include <QObject>
#include <QString>
#include <QUdpSocket>

#include <cstdint>

namespace miaopic {

/// 局域网无服务端 UDP 组播 + 广播实时同步通知器（高优先级唤醒通道）：
/// - 仅传输经 SHA-256 哈希后的素材库频道标识、发送者实例 ID 与单调序号（<= 512 B），零路径/文件隐私泄露；
/// - 发送端同步向 IPv4 局域网组播组（239.255.77.80，TTL=1）、各活跃网卡子网定向广播及 255.255.255.255 发包；
/// - 接收端按 (instanceId, seq) 幂等去重，防自身回环与多路重复触发；端口受限时静默降级至定时轮询保底。
class SyncLanNotifier : public QObject {
    Q_OBJECT

public:
    static constexpr quint16 kDefaultPort = 47829;
    static constexpr const char* kDefaultMulticastGroup = "239.255.77.80";
    static constexpr int kMaxDatagramBytes = 512;

    explicit SyncLanNotifier(QObject* parent = nullptr);
    ~SyncLanNotifier() override;

    static QString computeChannelHash(const QString& rawChannelKey);

    void setPortOverride(quint16 port);
    void configure(const QString& rawChannelKey, const QString& deviceId);
    bool start();
    void stop();
    bool retryBindIfInactive();

    /// 推送完成后立即广播变更唤醒信号；返回至少成功发出一份 UDP 报文与否。
    bool notifyChange(int pushedOps);

    [[nodiscard]] bool isActive() const noexcept { return m_active; }
    [[nodiscard]] bool multicastJoined() const noexcept { return m_multicastJoined; }
    [[nodiscard]] quint16 port() const noexcept { return m_port; }
    [[nodiscard]] QString channelHash() const { return m_channelHash; }
    [[nodiscard]] QString instanceId() const { return m_instanceId; }
    [[nodiscard]] QString statusSummary() const;

signals:
    void remoteChangeNotified(const QString& senderDeviceId, quint64 seq, int ops);
    void activeChanged();

private slots:
    void onReadyRead();

private:
    void setActive(bool active, bool multicastJoined);
    void handleDatagram(const QByteArray& raw);
    bool joinAllLanMulticastInterfaces();
    bool ensureSendSocket();

    QHostAddress m_multicastGroup;
    quint16 m_port = kDefaultPort;
    QString m_instanceId;
    QString m_channelHash;
    QString m_deviceId;
    quint64 m_sendSeq = 0;

    QUdpSocket* m_recvSocket = nullptr;
    QUdpSocket* m_sendSocket = nullptr;
    bool m_active = false;
    bool m_multicastJoined = false;
    QHash<QString, quint64> m_seenSeqByInstance;
};

}  // namespace miaopic
