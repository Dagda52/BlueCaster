/* Forced include: makes every printf in the LHDC V5 decoder a silent stub
 * (see shim.c). stdio.h is included first so its printf declaration is not
 * renamed, then the macro catches the decoder's calls. */
#ifndef BC_LHDC_SILENCE_H
#define BC_LHDC_SILENCE_H

#include <stdio.h>

#define printf bc_lhdc_silent_printf

#endif /* BC_LHDC_SILENCE_H */
