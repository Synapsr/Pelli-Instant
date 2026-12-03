import { Button } from '@heroui/react'
import { AlertTriangle, CircleCheck, Cpu, Download, MessageSquareText, ShieldCheck, Sparkles, XCircle } from 'lucide-react'
import { PackStatus, type PackActions, type PackCopy } from '@/components/precision/PackStatus'
import { PlusBadge } from '@/components/plus/PlusBadge'
import { SettingRow } from '@/components/ui/SettingRow'
import { Toggle } from '@/components/ui/Toggle'
import type { AdvisorFit, AdvisorStatus } from '@/lib/contract'
import { cn } from '@/lib/cn'
import { formatBytes, formatNumber } from '@/lib/format'
import { useLanguage, useT } from '@/lib/i18n'
import { useAdvisorStore } from '@/store/advisor-store'
import { usePlusStore } from '@/store/plus-store'
import { usePrefsStore } from '@/store/prefs-store'

/** "16 Go": memory is sold in binary gigabytes. */
export function formatMemory(bytes: number): string {
  return formatNumber(Math.round(bytes / 1024 ** 3), undefined, { style: 'unit', unit: 'gigabyte', unitDisplay: 'short' })
}

/** Seconds a photo, rounded: "6 s". */
export function formatSeconds(seconds: number): string {
  return formatNumber(Math.max(1, Math.round(seconds)), undefined, { style: 'unit', unit: 'second', unitDisplay: 'short' })
}

/** The language of the comments in the app's words ("français"). */
function languageName(code: string, uiLanguage: string): string {
  try {
    return new Intl.DisplayNames([uiLanguage], { type: 'language' }).of(code) ?? code
  } catch {
    return code
  }
}

/** The advisor pack's own words, and its store's actions. */
export function useAdvisorPackLine(status: AdvisorStatus): { copy: PackCopy; actions: PackActions } {
  const t = useT()
  const { download, pause, remove } = useAdvisorStore()
  const size = formatBytes(status.pack.diskBytes)
  return {
    copy: {
      installed: t('advisor.settings.installed', { size }),
      preparing: t('advisor.settings.preparing'),
      failedCheck: t('advisor.settings.failedCheck'),
      failedUnsupported: t('advisor.settings.failedUnsupported'),
      removeTitle: t('advisor.settings.removeTitle'),
      removeBody: t('advisor.settings.removeBody', { size }),
    },
    actions: { download, pause, remove },
  }
}

/** Whether this computer suits the advisor: memory, processor, time a photo, and why not. */
function ComputerCard({ fit }: { fit: AdvisorFit }) {
  const t = useT()
  const seconds = fit.measuredSeconds ?? fit.estimatedSeconds
  const tone = { good: 'text-success', slow: 'text-warning', unsupported: 'text-danger' }[fit.verdict]
  const Icon = { good: CircleCheck, slow: AlertTriangle, unsupported: XCircle }[fit.verdict]
  const machine = [fit.device, fit.memoryBytes ? formatMemory(fit.memoryBytes) : null].filter(Boolean).join(' · ')
  return (
    <div className="rounded-2xl border border-white/[0.07] p-4">
      <div className="flex items-center gap-2.5">
        <Cpu className="size-4 text-default-400" aria-hidden />
        <h4 className="text-[13px] font-semibold text-foreground">{t('advisor.settings.computer')}</h4>
        {machine && <span className="ml-auto truncate text-[12px] text-default-500">{machine}</span>}
      </div>
      <p className={cn('mt-3 flex items-center gap-2 text-[13px] font-medium', tone)}>
        <Icon className="size-4 shrink-0" aria-hidden />
        {t(`advisor.settings.${fit.verdict}`)}
      </p>
      {fit.verdict !== 'unsupported' && seconds !== null && (
        <p className="tabular mt-1 pl-6 text-[12px] text-default-500">
          {fit.measuredSeconds !== null ? t('advisor.settings.measured', { seconds: formatSeconds(seconds) }) : t('advisor.settings.estimated', { seconds: formatSeconds(seconds) })}
        </p>
      )}
      {fit.reasons.length > 0 && (
        <ul className="mt-2 space-y-1 pl-6">
          {fit.reasons.map((r) => (
            <li key={r} className="text-pretty text-[12px] leading-snug text-default-500">
              {t(`advisor.settings.reasons.${r}`, { memory: fit.memoryBytes ? formatMemory(fit.memoryBytes) : '?', seconds: seconds !== null ? formatSeconds(seconds) : '?' })}
            </li>
          ))}
        </ul>
      )}
    </div>
  )
}

/**
 * Settings → Advisor: what it does, that it stays on this computer, whether
 * this computer suits it (before its 3.4 GB download), then its install.
 * Hidden when the engine has no advisor.
 */
export function AdvisorSettings() {
  const status = useAdvisorStore((s) => s.status)
  return status ? <AdvisorPanel status={status} /> : null
}

function AdvisorPanel({ status }: { status: AdvisorStatus }) {
  const t = useT()
  const language = useLanguage()
  const plus = usePlusStore((s) => s.status.active)
  const openPlus = usePlusStore((s) => s.openDialog)
  const line = useAdvisorPackLine(status)
  const enabled = usePrefsStore((s) => s.advisorEnabled)
  const setEnabled = usePrefsStore((s) => s.setAdvisorEnabled)
  const { pack, fit } = status
  const absent = pack.state.status === 'absent'
  const ready = pack.state.status === 'ready'
  return (
    <div>
      <h3 className="mb-2 flex items-center gap-2 text-lg font-semibold tracking-tight text-foreground">
        {t('advisor.name')}
        {!plus && <PlusBadge />}
      </h3>
      <p className="max-w-[540px] text-pretty text-[13px] leading-snug text-default-500">{t('advisor.settings.intro')}</p>

      <div className="mt-4 flex items-start gap-3 rounded-2xl border border-success/20 bg-success/[0.06] px-4 py-3">
        <ShieldCheck className="mt-0.5 size-5 shrink-0 text-success" aria-hidden />
        <div>
          <p className="text-[13px] font-semibold text-foreground">{t('advisor.settings.localTitle')}</p>
          <p className="mt-0.5 text-pretty text-[12px] leading-snug text-default-500">{t('advisor.settings.localBody')}</p>
        </div>
      </div>

      <div className="mt-3">
        <ComputerCard fit={fit} />
      </div>

      <div className="mt-4">
        {!plus && !ready ? (
          <div className="flex items-center gap-4 rounded-2xl border border-[#a599f5]/25 bg-gradient-to-b from-[#5840f0]/[0.14] to-[#5840f0]/[0.04] p-4">
            <Sparkles className="size-5 shrink-0 text-[#c3b9fa]" aria-hidden />
            <div className="min-w-0 flex-1">
              <p className="text-[13px] font-semibold text-foreground">{t('advisor.settings.plusTitle')}</p>
              <p className="mt-0.5 text-pretty text-[12px] leading-snug text-default-500">{t('advisor.settings.plusBody')}</p>
            </div>
            <Button size="sm" radius="full" className="btn-brand shrink-0 px-4 text-[13px] font-semibold" onPress={() => openPlus('advisor')}>
              {t('advisor.settings.plusCta')}
            </Button>
          </div>
        ) : absent ? (
          fit.verdict !== 'unsupported' && (
            <div className="flex flex-wrap items-center gap-3">
              <Button radius="full" className="btn-brand h-10 px-5 text-[13px] font-semibold" startContent={<Download className="size-4" />} onPress={() => void line.actions.download()}>
                {fit.verdict === 'slow' ? t('advisor.settings.installAnyway') : t('advisor.settings.install')}
              </Button>
              <span className="text-[12px] text-default-500">{t('advisor.settings.size', { size: formatBytes(pack.sizeBytes) })}</span>
            </div>
          )
        ) : (
          <PackStatus pack={pack} wanted={false} removable copy={line.copy} actions={line.actions} className="pt-0" />
        )}
      </div>

      {ready && (
        <div className="mt-4">
          <SettingRow label={t('advisor.settings.enabled')} hint={t('advisor.settings.enabledHint')}>
            <Toggle isSelected={enabled} onValueChange={setEnabled} aria-label={t('advisor.settings.enabled')} />
          </SettingRow>
        </div>
      )}

      {ready && enabled && (
        <div className="mt-2 space-y-2 border-t border-white/[0.06] pt-4">
          <p className="flex items-start gap-2 text-pretty text-[12px] leading-snug text-default-500">
            <MessageSquareText className="mt-px size-3.5 shrink-0 text-default-400" aria-hidden />
            {t('advisor.settings.howTo')}
          </p>
          <p className="pl-[22px] text-pretty text-[12px] leading-snug text-default-500">{t('advisor.settings.language', { language: languageName(status.language, language) })}</p>
        </div>
      )}
    </div>
  )
}
