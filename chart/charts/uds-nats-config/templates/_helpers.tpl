{{/*
Expand the name of the chart.
*/}}
{{- define "uds-nats-config.name" -}}
{{- default .Chart.Name | trunc 63 | trimSuffix "-" }}
{{- end }}

{{/*
Create a default fully qualified app name.
We truncate at 63 chars because some Kubernetes name fields are limited to this (by the DNS naming spec).
If release name contains chart name it will be used as a full name.
*/}}
{{- define "uds-nats-config.fullname" -}}
{{- $name := default .Chart.Name }}
{{- if contains $name .Release.Name }}
{{- .Release.Name | trunc 63 | trimSuffix "-" }}
{{- else }}
{{- printf "%s-%s" .Release.Name $name | trunc 63 | trimSuffix "-" }}
{{- end }}
{{- end }}

{{/*
Create chart name and version as used by the chart label.
*/}}
{{- define "uds-nats-config.chart" -}}
{{- printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" | trunc 63 | trimSuffix "-" }}
{{- end }}

{{/*
Common labels
*/}}
{{- define "uds-nats-config.labels" -}}
helm.sh/chart: {{ include "uds-nats-config.chart" . }}
{{ include "uds-nats-config.selectorLabels" . }}
{{- if .Chart.AppVersion }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
{{- end }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
app.kubernetes.io/part-of: {{ .Release.Name | quote }}
{{- end }}

{{/*
Selector labels
*/}}
{{- define "uds-nats-config.selectorLabels" -}}
app.kubernetes.io/name: {{ include "uds-nats-config.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end }}

{{/*
Common annotations
*/}}
{{- define "uds-nats-config.annotations" -}}
uds.dev/package: "true"
uds.dev/package-version: {{ .Values.packageVersion | default "dev" | quote }}
uds.dev/package-description: "NATS configuration for UDS"
{{- end -}}

{{/*
External FQDN for passthrough exposure, built from
network.externalAccess.subdomain and domain: <subdomain>.<domain>
*/}}
{{- define "uds-nats-config.externalFqdn" -}}
{{- printf "%s.%s" .Values.network.externalAccess.subdomain .Values.domain -}}
{{- end -}}

{{/*
TLS configuration for the client listener. The returned object has three keys:
  - byo: the tls.client.byo object (may be empty)
  - certManager: normalized tls.client.certManager config, always the full
    shape {enabled, issuerRef{name,kind,group}, caBundle, duration,
    renewBefore} (strings); gate on .enabled, the dict is never empty.
  - external: the external-chain (nats-external-tls) inline material from
    tls.client.external.{cacert,cert,key} as {hit, crt, key, ca}; hit=false
    when unset. cert+key are required together; ca falls back to the full
    cert chain when cacert is unset (self-signed certs are their own root;
    CA-issued chains carry their roots).
Fails with a migration hint when a removed key (tls.byo,
tls.client.existingClientSecretName, tls.client.existingSecretName) is still
set; silently ignoring one would deploy generated certs where the operator
expected their own.
*/}}
{{- define "uds-nats-config.tls.clientConfig" -}}
{{- if hasKey .Values.tls "byo" }}
  {{- fail "tls.byo has moved: use tls.client.byo.{enabled,cacert,cert,key} (see docs/configuration.md)." }}
{{- end }}
{{- $client := .Values.tls.client | default dict }}
{{- if not (kindIs "map" $client) }}
  {{- fail "tls.client must be an object: see tls.client in chart/values.yaml for the schema." }}
{{- end }}
{{- range $legacy := list "existingClientSecretName" "existingSecretName" }}
  {{- if hasKey $client $legacy }}
    {{- fail (printf "tls.client.%s has been removed (Secret lookups are no longer used): supply the external-chain material inline via tls.client.external.{cacert,cert,key} as base64-encoded PEM." $legacy) }}
  {{- end }}
{{- end }}
{{- $ext := $client.external | default dict }}
{{- if not (kindIs "map" $ext) }}
  {{- fail "tls.client.external must be an object: set tls.client.external.{cacert,cert,key} as base64-encoded PEM." }}
{{- end }}
{{- $extOut := dict "hit" false }}
{{- if or $ext.cert $ext.key $ext.cacert }}
  {{- if or (empty $ext.cert) (empty $ext.key) }}
    {{- fail "tls.client.external requires cert and key together (base64-encoded PEM; cacert is optional and defaults to the cert chain)." }}
  {{- end }}
  {{- $extCrt := include "uds-nats-config.tls.normalizeB64" $ext.cert }}
  {{- $extKey := include "uds-nats-config.tls.normalizeB64" $ext.key }}
  {{- $extCa := $extCrt }}
  {{- if $ext.cacert }}
    {{- $extCa = include "uds-nats-config.tls.normalizeB64" $ext.cacert }}
  {{- end }}
  {{- if not (and (contains "-----BEGIN" ($extCrt | b64dec)) (contains "PRIVATE KEY" ($extKey | b64dec)) (contains "-----BEGIN" ($extCa | b64dec))) }}
    {{- fail "tls.client.external material must be base64-encoded PEM: decoded cert/cacert need a \"-----BEGIN CERTIFICATE-----\" block and key a \"-----BEGIN ... PRIVATE KEY-----\" block (encode with `base64 -w0 <file>.pem`; do not pass raw PEM or file paths)." }}
  {{- end }}
  {{- $extOut = dict "hit" true "crt" $extCrt "key" $extKey "ca" $extCa }}
{{- end }}
{{- $byo := $client.byo | default dict }}
{{- if not (kindIs "map" $byo) }}
  {{- fail "tls.client.byo must be an object (not a boolean): set tls.client.byo.enabled=true with tls.client.byo.cacert/cert/key as base64-encoded PEM." }}
{{- end }}
{{- $cm := $client.certManager | default dict }}
{{- if not (kindIs "map" $cm) }}
  {{- fail "tls.client.certManager must be an object (not a boolean): set tls.client.certManager.enabled=true with issuerRef.name and caBundle." }}
{{- end }}
{{- $caBundle := "" }}
{{- if $cm.enabled }}
  {{- if $byo.enabled }}
    {{- fail "tls.client.byo.enabled and tls.client.certManager.enabled are mutually exclusive: both claim the nats-server-tls Secret." }}
  {{- end }}
  {{- if not (dig "issuerRef" "name" "" $cm) }}
    {{- fail "tls.client.certManager.enabled=true requires tls.client.certManager.issuerRef.name (the Issuer/ClusterIssuer to request the client cert from)." }}
  {{- end }}
  {{- if empty $cm.caBundle }}
    {{- fail "tls.client.certManager.enabled=true requires tls.client.certManager.caBundle (base64-encoded PEM of the issuing CA; published to nats-tls-ca/nats-ca-bundle)." }}
  {{- end }}
  {{- $caBundle = include "uds-nats-config.tls.normalizeB64" $cm.caBundle }}
  {{- if not (contains "-----BEGIN" ($caBundle | b64dec)) }}
    {{- fail "tls.client.certManager.caBundle must be base64-encoded PEM (encode with `base64 -w0 <ca>.pem`; do not pass raw PEM or file paths)." }}
  {{- end }}
{{- end }}
{{- $cmOut := dict
      "enabled" ($cm.enabled | default false)
      "issuerRef" (dict
        "name" (dig "issuerRef" "name" "" $cm)
        "kind" (dig "issuerRef" "kind" "ClusterIssuer" $cm)
        "group" (dig "issuerRef" "group" "cert-manager.io" $cm))
      "caBundle" $caBundle
      "duration" ($cm.duration | default "2160h" | toString)
      "renewBefore" ($cm.renewBefore | default "360h" | toString) }}
{{- dict "byo" $byo "certManager" $cmOut "external" $extOut | toJson }}
{{- end }}

{{/*
tls.normalizeB64: strip whitespace from a base64 string.
*/}}
{{- define "uds-nats-config.tls.normalizeB64" -}}
{{- . | toString | replace "\n" "" | replace "\r" "" | replace " " "" -}}
{{- end }}

{{/*
TLS configuration for the cluster listener. The returned object has one key:
  - certManager: normalized tls.cluster.certManager (ADR 0002)
Default remains chart-generated self-signed; cert-manager delegation is the
only cluster knob; inline material is never accepted.
*/}}
{{- define "uds-nats-config.tls.clusterConfig" -}}
{{- $cluster := .Values.tls.cluster | default dict }}
{{- if not (kindIs "map" $cluster) }}
  {{- fail "tls.cluster must be an object: see tls.cluster in chart/values.yaml for the schema." }}
{{- end }}
{{- $cm := $cluster.certManager | default dict }}
{{- if not (kindIs "map" $cm) }}
  {{- fail "tls.cluster.certManager must be an object (not a boolean): set tls.cluster.certManager.enabled=true with issuerRef.name and caBundle." }}
{{- end }}
{{- $caBundle := "" }}
{{- if $cm.enabled }}
  {{- if not (dig "issuerRef" "name" "" $cm) }}
    {{- fail "tls.cluster.certManager.enabled=true requires tls.cluster.certManager.issuerRef.name (the Issuer/ClusterIssuer to request the cluster cert from)." }}
  {{- end }}
  {{- if empty $cm.caBundle }}
    {{- fail "tls.cluster.certManager.enabled=true requires tls.cluster.certManager.caBundle (base64-encoded PEM of the issuing CA; folded into nats-ca-bundle)." }}
  {{- end }}
  {{- $caBundle = include "uds-nats-config.tls.normalizeB64" $cm.caBundle }}
  {{- if not (contains "-----BEGIN" ($caBundle | b64dec)) }}
    {{- fail "tls.cluster.certManager.caBundle must be base64-encoded PEM (encode with `base64 -w0 <ca>.pem`; do not pass raw PEM or file paths)." }}
  {{- end }}
{{- end }}
{{- dict "certManager" (dict
      "enabled" ($cm.enabled | default false)
      "issuerRef" (dict
        "name" (dig "issuerRef" "name" "" $cm)
        "kind" (dig "issuerRef" "kind" "ClusterIssuer" $cm)
        "group" (dig "issuerRef" "group" "cert-manager.io" $cm))
      "caBundle" $caBundle
      "duration" ($cm.duration | default "2160h" | toString)
      "renewBefore" ($cm.renewBefore | default "360h" | toString)) | toJson }}
{{- end }}

{{/*
tls.clusterCert: cluster-listener (server-to-server) cert. Two sources:
  - tls.cluster.certManager.enabled: issuance delegated to the cluster
    Certificate CR in nats-certificates.yaml; crt/key returned empty, ca is
    the operator caBundle folded into nats-ca-bundle (ADR 0002).
  - otherwise: chart-generated self-signed (internal-only, never
    operator-supplied), reused across upgrades via lookup; rotate by deleting
    the Secret and re-deploying.
The upstream chart's route URLs use the short peer DNS form, hence the
headless SANs. Fully-qualified SANs derive the namespace from
.Release.Namespace; the `nats-headless` service name comes from the upstream
chart.
Returns JSON {mode, crt, key, ca} (base64).
*/}}
{{- define "uds-nats-config.tls.clusterCert" -}}
{{- $cm := (include "uds-nats-config.tls.clusterConfig" . | fromJson).certManager }}
{{- $out := dict }}
{{- if $cm.enabled }}
  {{- $out = dict "mode" "certManager" "crt" "" "key" "" "ca" $cm.caBundle }}
{{- else }}
{{- with lookup "v1" "Secret" .Release.Namespace "nats-cluster-tls" }}
  {{- $out = dict "mode" "generated" "crt" (index .data "tls.crt") "key" (index .data "tls.key") "ca" (index .data "ca.crt") }}
{{- else }}
  {{- $ns := .Release.Namespace -}}
  {{- $altNames := list "localhost" "nats-headless" "*.nats-headless" (printf "nats-headless.%s.svc.cluster.local" $ns) (printf "*.nats-headless.%s.svc.cluster.local" $ns) }}
  {{- $ca := genCA "nats-cluster-ca" 3650 }}
  {{- $cert := genSignedCert "nats-cluster" (list "127.0.0.1") $altNames 3650 $ca }}
  {{- $out = dict "mode" "generated" "crt" ($cert.Cert | b64enc) "key" ($cert.Key | b64enc) "ca" ($ca.Cert | b64enc) }}
{{- end }}
{{- end }}
{{- $out | toJson }}
{{- end }}


{{/*
tls.clientCert: client-listener cert. Three sources:
  - tls.client.certManager.enabled: issuance delegated to the Certificate CRs
    in nats-certificates.yaml; crt/key returned empty, ca is the operator
    caBundle for the trust ConfigMaps (ADR 0002).
  - tls.client.byo.enabled: inline base64-PEM material from
    tls.client.byo.{cacert,cert,key} (validated by decoding), SANs are the
    operator's responsibility (sans returned empty).
  - otherwise: chart-generated self-signed, reused across
    upgrades via lookup keyed on the SAN-drift annotation
    (uds.dev/nats-client-sans). Fully-qualified SANs derive the namespace
    from .Release.Namespace; the external FQDN is added only when
    network.externalAccess.enabled.
Call with (dict "root" $ "extHit" <bool>). When the external secret is live
the external FQDN is deliberately NOT a SAN on the generated cert: Go's TLS
selection serves the first SAN-matching chain, so a generated cert carrying
that SAN would shadow the second chain for external SNI (ADR 0003). Without
it the SAN is kept so the fallback duplicate serves external clients.
Returns JSON {mode, crt, key, ca, sans} (base64; sans is the comma-joined SAN
list, empty for byo/certManager).
*/}}
{{- define "uds-nats-config.tls.clientCert" -}}
{{- $root := .root }}
{{- $cfg := include "uds-nats-config.tls.clientConfig" $root | fromJson }}
{{- $byo := $cfg.byo }}
{{- $out := dict }}
{{- if $cfg.certManager.enabled }}
  {{- $out = dict "mode" "certManager" "crt" "" "key" "" "ca" $cfg.certManager.caBundle "sans" "" }}
{{- else if $byo.enabled }}
  {{- if or (empty $byo.cacert) (empty $byo.cert) (empty $byo.key) }}
    {{- fail "tls.client.byo.enabled=true requires tls.client.byo.cacert, tls.client.byo.cert, and tls.client.byo.key (base64-encoded PEM; SANs must cover the in-cluster service names and, when external access is enabled, the external FQDN)." }}
  {{- end }}
  {{- $ca := include "uds-nats-config.tls.normalizeB64" $byo.cacert }}
  {{- $crt := include "uds-nats-config.tls.normalizeB64" $byo.cert }}
  {{- $key := include "uds-nats-config.tls.normalizeB64" $byo.key }}
  {{- if not (and (contains "-----BEGIN" ($ca | b64dec)) (contains "-----BEGIN" ($crt | b64dec)) (contains "PRIVATE KEY" ($key | b64dec))) }}
    {{- fail "tls.client.byo material must be base64-encoded PEM: decoded cacert/cert need a \"-----BEGIN CERTIFICATE-----\" block and key a \"-----BEGIN ... PRIVATE KEY-----\" block (encode with `base64 -w0 <file>.pem`; do not pass raw PEM or file paths)." }}
  {{- end }}
  {{- $out = dict "mode" "byo" "crt" $crt "key" $key "ca" $ca "sans" "" }}
{{- else }}
  {{- $ns := $root.Release.Namespace }}
  {{- $altNames := list "nats" (printf "nats.%s.svc" $ns) (printf "nats.%s.svc.cluster.local" $ns) "localhost" }}
  {{- if and $root.Values.network.externalAccess.enabled (not .extHit) }}
    {{- $altNames = append $altNames (include "uds-nats-config.externalFqdn" $root) }}
  {{- end }}
  {{- $sans := join "," $altNames }}
  {{- $existing := lookup "v1" "Secret" $root.Release.Namespace "nats-server-tls" }}
  {{- $existingSans := "" }}
  {{- if $existing }}
    {{- $existingSans = dig "metadata" "annotations" "uds.dev/nats-client-sans" "" $existing }}
  {{- end }}
  {{- if and $existing (eq $existingSans $sans) }}
    {{- $out = dict "mode" "generated" "crt" (index $existing.data "tls.crt") "key" (index $existing.data "tls.key") "ca" (index $existing.data "ca.crt") "sans" $sans }}
  {{- else }}
    {{- $ca := genCA "nats-ca" 3650 }}
    {{- $cert := genSignedCert "nats" (list "127.0.0.1") $altNames 3650 $ca }}
    {{- $out = dict "mode" "generated" "crt" ($cert.Cert | b64enc) "key" ($cert.Key | b64enc) "ca" ($ca.Cert | b64enc) "sans" $sans }}
  {{- end }}
{{- end }}
{{- $out | toJson }}
{{- end }}
