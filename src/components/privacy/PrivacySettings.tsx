import { ShieldCheck } from 'lucide-react'
import { SettingRow as Row } from '@/components/ui/SettingRow'
import { Toggle } from '@/components/ui/Toggle'
import { useT } from '@/lib/i18n'
import { useAppStore } from '@/store/app-store'

/** Settings → Privacy: what is never sent, and the usage statistics switch. */
export function PrivacySettings() {
  const t = useT()
  const telemetry = useAppStore((s) => s.settings?.telemetry ?? true)
  const update = useAppStore((s) => s.updateSettings)
  return (
    <div>
      <h3 className="mb-2 text-lg font-semibold tracking-tight text-foreground">{t('settings.nav.privacy')}</h3>
      <div className="mt-3 flex items-center gap-3 rounded-2xl border border-success/20 bg-success/[0.06] px-4 py-3">
        <ShieldCheck className="size-5 shrink-0 text-success" aria-hidden />
        <p className="text-pretty text-[13px] font-medium leading-snug text-foreground">{t('settings.privacy.never')}</p>
      </div>
      <Row
        label={t('settings.privacy.telemetry')}
        hint={
          <>
            {t('settings.privacy.telemetryHint')}
            <span className="mt-1 block text-[11px] text-default-400">{t('settings.privacy.offNote')}</span>
          </>
        }
      >
        <Toggle isSelected={telemetry} onValueChange={(on) => void update({ telemetry: on })} aria-label={t('settings.privacy.telemetry')} />
      </Row>
    </div>
  )
}
