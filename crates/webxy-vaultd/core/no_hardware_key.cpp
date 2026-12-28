// KeePassXC 2.8 has no build without hardware keys, and its code for them links
// USB and smartcard libraries.
#include "keys/drivers/YubiKey.h"

YubiKey::YubiKey() = default;

YubiKey* YubiKey::instance()
{
    static YubiKey none;
    return &none;
}

QString YubiKey::errorMessage()
{
    return "hardware keys are not used here";
}

YubiKey::ChallengeResult YubiKey::challenge(YubiKeySlot, const QByteArray&, Botan::secure_vector<char>&)
{
    return ChallengeResult::YCR_ERROR;
}
