declare module 'solc' {
  export interface SolcImportResult {
    contents?: string;
    error?: string;
  }

  export interface SolcCallbacks {
    import?: (path: string) => SolcImportResult;
  }

  const solc: {
    compile(input: string, callbacks?: SolcCallbacks): string;
    version(): string;
  };

  export default solc;
}
