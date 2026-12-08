# @michaelfromyeg/weft-schema

JSON Schemas (draft 2020-12) for [weft](https://github.com/michaelfromyeg/weft)'s
manifests, for editor autocomplete and validators:

```yaml
# yaml-language-server: $schema=https://unpkg.com/@michaelfromyeg/weft-schema@2/dist/schemas/weft-yaml.schema.json
```

The others are `marketplace-yaml`, `weft-lock`, `cases-yaml`, `hooks-json` and
`settings-yaml` (`.schema.json` each). Since 2.0 this package holds only the schemas;
weft itself is a single binary (`brew install michaelfromyeg/tap/weft`).
