import { useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { toast } from 'sonner';
import { Button } from '@/components/ui/button';
import { Checkbox } from '@/components/ui/checkbox';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { Label } from '@/components/ui/label';
import { useSettings } from '@/context/SettingsContext';
import {
  applyPeerModelSettings,
  modelSettingsEntryId,
  previewPeerModelSettings,
  type ModelSettingsImportEntry,
  type ModelSettingsPreviewInfo,
} from '@/lib/backend/devices';

function errorMessage(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

/** Display label of one preview entry; the label is never an API key (#3662). */
function entryLabel(
  entry: ModelSettingsImportEntry,
  t: (key: string) => string,
) {
  const base = entry.label || t(`devices.import.kind.${entry.kind}`);
  return entry.kind === 'complexityModelMapping' && entry.key
    ? `${base} (${entry.key})`
    : base;
}

interface ModelSettingsImportDialogProps {
  nodeId: string;
  deviceName: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}

/**
 * The model and provider settings import dialog (#3662): previews what the
 * paired device would change, lets the user include or exclude API keys
 * (checked by default) and choose per conflict, and writes nothing before
 * Import is clicked. Cancel and closing the dialog change nothing.
 *
 * The parent mounts this component only while the dialog is open, so every
 * open starts from the default state (keys included, all conflicts kept).
 */
export function ModelSettingsImportDialog({
  nodeId,
  deviceName,
  open,
  onOpenChange,
}: ModelSettingsImportDialogProps) {
  const { t } = useTranslation();
  const { reload } = useSettings();
  const [includeApiKeys, setIncludeApiKeys] = useState(true);
  const [preview, setPreview] = useState<ModelSettingsPreviewInfo | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // Only `overwrite` choices are stored; a conflict without an entry keeps
  // the local value, which is also the default choice shown.
  const [choices, setChoices] = useState<Record<string, 'overwrite' | 'keep'>>(
    {},
  );
  const [applying, setApplying] = useState(false);

  // Preview on open and whenever the key choice changes: the comparison
  // itself depends on the key choice, so a stale preview would show the
  // wrong conflicts. The preview never writes anything.
  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setError(null);
    previewPeerModelSettings(nodeId, includeApiKeys)
      .then((result) => {
        if (!cancelled) {
          setPreview(result);
        }
      })
      .catch((err: unknown) => {
        if (!cancelled) {
          setError(errorMessage(err));
        }
      })
      .finally(() => {
        if (!cancelled) {
          setLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [nodeId, includeApiKeys]);

  const handleImport = async () => {
    setApplying(true);
    try {
      const summary = await applyPeerModelSettings(
        nodeId,
        includeApiKeys,
        choices,
      );
      await reload();
      toast.success(
        t('devices.import.success', {
          added: summary.added,
          overwritten: summary.overwritten,
          kept: summary.kept,
        }),
      );
      onOpenChange(false);
    } catch (err) {
      toast.error(errorMessage(err));
    } finally {
      setApplying(false);
    }
  };

  const nothingToImport =
    preview !== null &&
    preview.missing.length === 0 &&
    preview.conflicts.length === 0;

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent data-testid="import-dialog">
        <DialogHeader>
          <DialogTitle>
            {t('devices.import.title', { name: deviceName })}
          </DialogTitle>
          <DialogDescription>
            {t('devices.import.description')}
          </DialogDescription>
        </DialogHeader>

        <div className="space-y-4">
          <div className="flex items-center gap-2">
            <Checkbox
              id="import-include-api-keys"
              checked={includeApiKeys}
              onCheckedChange={(checked) => setIncludeApiKeys(checked === true)}
              data-testid="include-api-keys-checkbox"
            />
            <Label htmlFor="import-include-api-keys">
              {t('devices.import.includeApiKeys')}
            </Label>
          </div>

          {loading && (
            <p
              className="text-muted-foreground text-sm"
              data-testid="import-loading"
            >
              {t('devices.import.loading')}
            </p>
          )}
          {error && (
            <p className="text-destructive text-sm" data-testid="import-error">
              {error}
            </p>
          )}
          {nothingToImport && !loading && !error && (
            <p
              className="text-muted-foreground text-sm"
              data-testid="import-empty"
            >
              {t('devices.import.nothing')}
            </p>
          )}

          {preview && preview.missing.length > 0 && (
            <div className="space-y-1">
              <p className="text-sm font-medium">
                {t('devices.import.missingTitle')}
              </p>
              <ul
                className="text-muted-foreground text-sm"
                data-testid="import-missing-list"
              >
                {preview.missing.map((entry) => (
                  <li key={modelSettingsEntryId(entry)}>
                    {entryLabel(entry, t)}
                  </li>
                ))}
              </ul>
            </div>
          )}

          {preview && preview.conflicts.length > 0 && (
            <div className="space-y-2">
              <p className="text-sm font-medium">
                {t('devices.import.conflictsTitle')}
              </p>
              <div className="space-y-3" data-testid="import-conflict-list">
                {preview.conflicts.map((entry) => {
                  const id = modelSettingsEntryId(entry);
                  const choice = choices[id] ?? 'keep';
                  return (
                    <div key={id} className="space-y-1">
                      <p className="text-sm">{entryLabel(entry, t)}</p>
                      <div className="flex gap-4">
                        <div className="flex items-center gap-2">
                          <input
                            type="radio"
                            id={`conflict-${id}-overwrite`}
                            name={`conflict-${id}`}
                            checked={choice === 'overwrite'}
                            onChange={() =>
                              setChoices((prev) => ({
                                ...prev,
                                [id]: 'overwrite',
                              }))
                            }
                            data-testid={`conflict-choice-${id}-overwrite`}
                          />
                          <Label htmlFor={`conflict-${id}-overwrite`}>
                            {t('devices.import.overwrite')}
                          </Label>
                        </div>
                        <div className="flex items-center gap-2">
                          <input
                            type="radio"
                            id={`conflict-${id}-keep`}
                            name={`conflict-${id}`}
                            checked={choice === 'keep'}
                            onChange={() =>
                              setChoices((prev) => ({
                                ...prev,
                                [id]: 'keep',
                              }))
                            }
                            data-testid={`conflict-choice-${id}-keep`}
                          />
                          <Label htmlFor={`conflict-${id}-keep`}>
                            {t('devices.import.keepLocal')}
                          </Label>
                        </div>
                      </div>
                    </div>
                  );
                })}
              </div>
            </div>
          )}
        </div>

        <DialogFooter>
          <Button
            variant="outline"
            onClick={() => onOpenChange(false)}
            data-testid="import-cancel-button"
          >
            {t('devices.import.cancel')}
          </Button>
          <Button
            onClick={() => void handleImport()}
            disabled={loading || error !== null || applying || nothingToImport}
            data-testid="import-confirm-button"
          >
            {applying
              ? t('devices.import.importing')
              : t('devices.import.import')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

export default ModelSettingsImportDialog;
