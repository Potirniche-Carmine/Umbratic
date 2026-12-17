#pragma once
#import <Foundation/Foundation.h>

// Shared production validation used by the app, trusted helper, and offline tests.
// Failures throw std::runtime_error with an actionable user-facing message.
NSString *UMUpdateArchitecture(void);
// The standard per-user data folder, used unless UMBRATIC_HOME or a sibling umbratic-root.txt names another.
NSString *UMDefaultDataRoot(void);
NSString *UMResolvedDataRoot(void);
NSString *UMUpdateRoot(void);
NSString *UMCanonicalUpdatePath(NSString *path);
NSString *UMUpdateVersion(NSString *tag);
void UMRequireManagedInstallation(NSString *root, NSString *app);
NSString *UMManagedUpdateApp(NSString *root, NSString *runningApp);
void UMCreatePrivateDirectory(NSString *path);
void UMWriteUpdatePlist(NSDictionary *value, NSString *path);
NSDictionary *UMReadUpdatePlist(NSString *path);
NSString *UMUpdateSHA256(NSString *path);
void UMVerifyUpdateArchive(NSString *archive, NSString *sha256);
void UMExtractUpdateArchive(NSString *archive, NSString *directory);
void UMValidateUpdateApp(NSString *app, NSString *version, NSString *architecture, NSString *currentApp);
void UMClearUpdateQuarantine(NSString *app);
// Copies the signed helper into the update folder and returns the copy to run.
NSString *UMStageUpdateHelper(NSString *source, NSString *directory, NSString *currentApp);
NSDictionary *UMUpdateProcessIdentity(pid_t pid);
bool UMUpdateProcessMatches(pid_t pid, NSDictionary *identity);
int UMRunUpdateInstallJob(NSString *jobPath);
